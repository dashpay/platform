package org.dashfoundation.example.ui.masternodes

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.createSavedStateHandle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.GatedBottomSheet
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.ReleasePaymentHoldButton
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.WithdrawalCoreFeeNote
import org.dashfoundation.example.ui.components.WithdrawalPayoutRows
import org.dashfoundation.example.ui.components.rememberWithdrawalPayout
import org.dashfoundation.example.util.KeyLimitsFormatting
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * One tracked masternode: its record, its label, and a withdrawal of its
 * Platform credits signed with a key the person types. Port of
 * `TrackedMasternodeDetailView.swift` (SwiftExampleApp,
 * dashpay/platform#7743), over
 * `PlatformWalletManager.refreshTrackedMasternode`,
 * `setTrackedMasternodeLabel`, `untrackMasternode`, `verifyMasternodeKey`
 * and `trackedMasternodeWithdraw`.
 *
 * [proTxHashHex] is the proTxHash in wire order, as the records carry it.
 * The typed key is never stored: see [TrackedMasternodeDetailViewModel].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TrackedMasternodeDetailScreen(proTxHashHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()
    val model: TrackedMasternodeDetailViewModel =
        viewModel { TrackedMasternodeDetailViewModel(createSavedStateHandle()) }
    val proTxHash = remember(proTxHashHex) { proTxHashHex.hexToBytes() }

    // The manager and the SDK are the network: another one resets the screen.
    LaunchedEffect(proTxHashHex, manager, sdk) {
        val activeSdk = sdk
        model.bind(
            proTxHash = proTxHash,
            manager = manager,
            network = manager?.network?.networkName,
            calls = manager?.let(::ManagerTrackedMasternodeCalls),
            sdk = activeSdk,
            readBalance = activeSdk?.let { read -> { identityId -> read.identities.fetchBalance(identityId) } },
        )
    }
    DisposableEffect(model) {
        onDispose { model.screenLeft() }
    }
    // Leaving would forget a running withdrawal, and a second one could then be submitted.
    BackHandler(enabled = model.withdrawing) {}
    LaunchedEffect(model.stopped) {
        if (model.stopped) navController.popBackStack()
    }

    val record = model.record
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(record?.label ?: MasternodeDisplay.proTxHashShort(proTxHash)) },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !model.withdrawing) {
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
            when {
                record != null -> {
                    SummarySection(model, record)
                    LabelSection(model, record)
                    IdentitySection(record)
                    KeysSection(record)
                    // Only evonodes take part in Platform and hold credits.
                    if (record.isEvonode) BalanceSection(model)
                    StopSection(model)
                }
                !model.loaded -> CircularProgressIndicator()
                else -> Note(
                    "This masternode is not tracked on the active network.",
                    Modifier.testTag("trackedMasternode.notTracked"),
                )
            }
        }
    }

    if (model.withdrawFormOpen) {
        WithdrawSheet(model, payoutAddress = record?.payoutAddress)
    }
}

@Composable
private fun SummarySection(model: TrackedMasternodeDetailViewModel, record: PlatformMasternode) {
    FormSection {
        LabeledContent(
            MasternodeDisplay.typeName(record.isEvonode),
            MasternodeDisplay.statusName(record.status),
            modifier = Modifier.testTag("trackedMasternode.status"),
        )
        LabeledContent("Service", record.serviceAddress ?: "Unknown")
        SubmitButton(
            text = "Refresh",
            isLoading = model.refreshing,
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.refresh"),
            onClick = model::refresh,
        )
        model.refreshError?.let { ErrorText(it, "trackedMasternode.refreshError") }
    }
}

@Composable
private fun LabelSection(model: TrackedMasternodeDetailViewModel, record: PlatformMasternode) {
    FormSection(title = "Label") {
        OutlinedTextField(
            value = model.labelText,
            onValueChange = { model.labelText = it },
            label = { Text("No label") },
            singleLine = true,
            enabled = !model.renaming,
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.labelField"),
        )
        SubmitButton(
            text = "Rename",
            isLoading = model.renaming,
            enabled = model.labelText != record.label.orEmpty(),
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.rename"),
            onClick = model::rename,
        )
        model.renameError?.let { ErrorText(it, "trackedMasternode.renameError") }
    }
}

@Composable
private fun IdentitySection(record: PlatformMasternode) {
    FormSection(title = "Identity") {
        CopyableValue("proTxHash", record.proTxHashHex)
        LabeledContent(
            "Registration",
            if (record.hasRegistration) "Height ${record.registrationHeight}" else "Not fetched",
        )
        record.platformHttpPort?.let { LabeledContent("Platform HTTP Port", it.toString()) }
    }
}

@Composable
private fun KeysSection(record: PlatformMasternode) {
    val rows = listOfNotNull(
        record.ownerAddress?.let { "Owner Address" to it },
        record.votingAddress?.let { "Voting Address" to it },
        record.operatorPublicKey?.let { "Operator Key (BLS)" to it.toHex() },
        record.platformNodeId?.let { "Platform Node ID" to it.toHex() },
        record.payoutAddress?.let { "Payout Address" to it },
    )
    if (rows.isEmpty()) return
    // Public values only: addresses and public keys of the masternode.
    FormSection(title = "Keys") {
        rows.forEach { (label, value) -> CopyableValue(label, value) }
    }
}

@Composable
private fun BalanceSection(model: TrackedMasternodeDetailViewModel) {
    val balance = model.balance
    FormSection(title = "Claimable Balance") {
        when {
            model.balanceLoading -> Note("Fetching…")
            balance != null -> {
                LabeledContent(
                    "Claimable",
                    "$balance credits",
                    modifier = Modifier.testTag("trackedMasternode.balance"),
                )
                LabeledContent("≈ DASH", KeyLimitsFormatting.dash(balance.toULong()))
            }
        }
        if (!model.balanceLoading) {
            model.balanceError?.let { Note(it, Modifier.testTag("trackedMasternode.balanceError")) }
        }
        OutlinedButton(
            onClick = model::refreshBalance,
            enabled = !model.balanceLoading && !model.withdrawing,
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.refreshBalance"),
        ) { Text("Refresh Balance") }
        if ((balance ?: 0) > 0) {
            SubmitButton(
                text = "Withdraw",
                isLoading = model.withdrawing,
                modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.withdrawButton"),
                onClick = model::openWithdrawForm,
            )
        }
        model.withdrawResult?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.testTag("trackedMasternode.withdraw.result"),
            )
        }
        // Here too: an outcome that is not known outlives the form.
        if (!model.withdrawFormOpen) {
            model.withdrawError?.let { ErrorText(it, "trackedMasternode.withdraw.lastError") }
            WithdrawalHold(model)
        }
    }
}

/**
 * Under a held withdrawal's text: the balances that inform the person, and
 * the confirmed release. Nothing when no withdrawal is held. Shown under the
 * balance, or in the form while it is open, never in both at once.
 */
@Composable
private fun WithdrawalHold(model: TrackedMasternodeDetailViewModel) {
    val held = model.heldWithdrawal ?: return
    model.heldBalancesText?.let { Note(it, Modifier.testTag("trackedMasternode.withdraw.heldBalances")) }
    if (!model.withdrawing) {
        ReleasePaymentHoldButton(
            failure = held,
            testTagPrefix = "trackedMasternode.withdraw",
            label = MasternodeCredits.RELEASE_LABEL,
            dialogTitle = MasternodeCredits.RELEASE_DIALOG_TITLE,
            dialogText = MasternodeCredits.RELEASE_DIALOG_TEXT,
            onRelease = model::releaseHold,
        )
    }
}

@Composable
private fun StopSection(model: TrackedMasternodeDetailViewModel) {
    var confirming by remember { mutableStateOf(false) }
    FormSection {
        TextButton(
            onClick = { confirming = true },
            enabled = !model.withdrawing && !model.stopping,
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.stopTracking"),
        ) { Text("Stop Tracking", color = MaterialTheme.colorScheme.error) }
        model.stopError?.let { ErrorText(it, "trackedMasternode.stopTrackingError") }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Stop tracking this masternode?") },
            text = { Text("It is removed from this device only. The masternode itself is not changed.") },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        model.stopTracking()
                    },
                    modifier = Modifier.testTag("trackedMasternode.stopTracking.confirm"),
                ) { Text("Stop Tracking", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = {
                TextButton(
                    onClick = { confirming = false },
                    modifier = Modifier.testTag("trackedMasternode.stopTracking.cancel"),
                ) { Text("Cancel") }
            },
        )
    }
}

/**
 * The withdrawal form. It cannot be closed while a withdrawal runs: leaving
 * would forget the running call, and a second one could then be submitted.
 * Its window refuses screenshots.
 */
@Composable
private fun WithdrawSheet(model: TrackedMasternodeDetailViewModel, payoutAddress: String?) {
    GatedBottomSheet(
        busy = { model.withdrawing },
        onDismiss = model::closeWithdrawForm,
        secure = true,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .imePadding()
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("Withdraw Credits", style = MaterialTheme.typography.titleLarge)

            FormSection(title = "Amount") {
                OutlinedTextField(
                    value = model.amountText,
                    onValueChange = { model.amountText = it },
                    label = { Text("Amount (DASH)") },
                    singleLine = true,
                    enabled = !model.withdrawing,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                    modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.withdraw.amountField"),
                )
                val credits = model.amountCredits
                if (credits != null) {
                    LabeledContent("Credits", credits.toString())
                    WithdrawalPayoutRows(
                        credits,
                        rememberWithdrawalPayout(credits, source = model, read = model::withdrawalPayout),
                        testTagPrefix = "trackedMasternode.withdraw",
                    )
                } else {
                    model.withdrawalAmounts?.let {
                        Note(
                            MasternodeCredits.amountNote(it),
                            Modifier.testTag("trackedMasternode.withdraw.amountNote"),
                        )
                    }
                }
                WithdrawalCoreFeeNote()
            }

            FormSection(title = "Signing Key") {
                WithdrawalKeyPicker(model)
                OutlinedTextField(
                    value = model.keyText,
                    onValueChange = model::onKeyTextChange,
                    label = { Text("Private key (WIF or 64 hex characters)") },
                    singleLine = true,
                    enabled = !model.withdrawing,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        autoCorrectEnabled = false,
                        keyboardType = KeyboardType.Password,
                    ),
                    modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.withdraw.keyField"),
                )
                Note("The key is used for this one withdrawal and is never stored.")
            }

            FormSection(title = "Destination") {
                if (model.role == MasternodeKeyRole.OWNER_PAYOUT) {
                    OutlinedTextField(
                        value = model.destinationText,
                        onValueChange = { model.destinationText = it },
                        label = { Text("Dash address (optional)") },
                        singleLine = true,
                        enabled = !model.withdrawing,
                        keyboardOptions = KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                        ),
                        modifier = Modifier.fillMaxWidth()
                            .testTag("trackedMasternode.withdraw.destinationField"),
                    )
                    Note("Leave empty to pay the payout address.")
                } else {
                    LabeledContent("Payout Address", payoutAddress ?: "Registered payout address")
                    Note("The owner key can only pay the registered payout address.")
                }
            }

            model.withdrawError?.let { ErrorText(it, "trackedMasternode.withdraw.error") }
            WithdrawalHold(model)

            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedButton(
                    onClick = model::closeWithdrawForm,
                    enabled = !model.withdrawing,
                    modifier = Modifier.weight(1f).testTag("trackedMasternode.withdraw.cancel"),
                ) { Text("Cancel") }
                SubmitButton(
                    text = "Withdraw",
                    isLoading = model.withdrawing,
                    enabled = model.canSubmitWithdrawal,
                    modifier = Modifier.weight(1f).testTag("trackedMasternode.withdraw.submit"),
                    onClick = model::withdraw,
                )
            }
        }
    }
}

/** The key roles Rust says can sign a withdrawal, one segment each. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun WithdrawalKeyPicker(model: TrackedMasternodeDetailViewModel) {
    val roles = model.withdrawalRoles
    if (roles.isEmpty()) return
    SingleChoiceSegmentedButtonRow(
        modifier = Modifier.fillMaxWidth().testTag("trackedMasternode.withdraw.rolePicker"),
    ) {
        roles.forEachIndexed { index, role ->
            SegmentedButton(
                selected = model.role == role,
                onClick = { model.role = role },
                enabled = !model.withdrawing,
                shape = SegmentedButtonDefaults.itemShape(index = index, count = roles.size),
                modifier = Modifier.testTag("trackedMasternode.withdraw.rolePicker.${role.name}"),
            ) { Text(MasternodeDisplay.withdrawalKeyName(role)) }
        }
    }
}

/** A public value shown in full, selectable so it can be copied. */
@Composable
internal fun CopyableValue(label: String, value: String) {
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp)) {
        Text(label, style = MaterialTheme.typography.bodyMedium)
        SelectionContainer {
            Text(
                value,
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}
