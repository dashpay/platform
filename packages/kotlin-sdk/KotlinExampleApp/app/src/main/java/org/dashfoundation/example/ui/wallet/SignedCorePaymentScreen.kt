package org.dashfoundation.example.ui.wallet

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
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.flow.MutableStateFlow
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.credits.PaymentFormViewModel
import org.dashfoundation.example.ui.credits.paymentFormViewModel
import org.dashfoundation.example.util.formatDuffs

/**
 * Developer screen: sign a Core payment and reserve its inputs without
 * sending it, then broadcast it or release it, as a wallet does that hands
 * the signed bytes to a payee first (a BIP70-style payment). Over
 * `ManagedPlatformWallet.buildSignedPayment`, `broadcastSigned` and
 * `releaseReservation`, with the OP_RETURN and output order controls.
 *
 * The Send flow (`SendTransactionScreen`) signs and sends in one step; this
 * is not part of it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SignedCorePaymentScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val context = LocalContext.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallets by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap())
    }.collectAsStateWithLifecycle()
    val model: SignedCorePaymentViewModel = viewModel { SignedCorePaymentViewModel(container.applicationScope) }
    val sending = paymentFormViewModel()
    var pickedWallet by rememberSaveable { mutableStateOf<String?>(null) }
    val walletIdHexes = wallets.keys.sorted()
    val walletIdHex = pickedWallet.takeIf { it in walletIdHexes } ?: walletIdHexes.firstOrNull()
    val signed = model.payment

    // Leaving would forget a running broadcast, and another payment could then be sent.
    BackHandler(enabled = sending.isSubmitting) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Signed Core Payment") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !sending.isSubmitting) {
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
            FormSection(title = "Wallet") {
                if (walletIdHex == null) {
                    Note("No wallet is loaded.")
                } else {
                    AccessiblePicker(
                        label = "Wallet",
                        options = walletIdHexes,
                        selected = walletIdHex,
                        optionLabel = { it.take(12) + "…" },
                        testTag = "signedPayment.wallet",
                        enabled = signed == null && !model.isWorking,
                        onSelected = { pickedWallet = it },
                    )
                }
            }
            PaymentForm(model, enabled = signed == null && !model.isWorking && sending.permitsPayment)
            SubmitButton(
                text = "Build and Sign",
                isLoading = model.isWorking && signed == null,
                enabled = walletIdHex != null && signed == null && model.request != null && sending.permitsPayment,
                modifier = Modifier.fillMaxWidth().testTag("signedPayment.build"),
            ) {
                model.build { request ->
                    val current = checkNotNull(container.walletManagerStore.activeManager.value) {
                        "No active wallet manager"
                    }
                    val wallet = checkNotNull(current.wallets.value[walletIdHex]) { "The wallet is not loaded." }
                    WalletSignedCorePayment.build(
                        wallet = wallet,
                        network = current.network,
                        coreSignerHandle = current.mnemonicResolverHandle,
                        request = request,
                    )
                }
            }
            if (signed != null) SignedSection(model, sending, signed) { copyPlainText(context, "Transaction", it) }
            model.status?.let {
                SelectionContainer {
                    Text(
                        it,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (model.statusIsError) {
                            MaterialTheme.colorScheme.error
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                        modifier = Modifier.testTag("signedPayment.status"),
                    )
                }
            }
            if (sending.isDone) Note("Open this screen again to sign another payment.")
            val failure = sending.failure
            if (failure != null) {
                PaymentHoldSection("Broadcast", failure, "signedPayment.sending", onRelease = sending::release)
            } else {
                sending.error?.let { Note(it) }
            }
        }
    }
}

@Composable
private fun PaymentForm(model: SignedCorePaymentViewModel, enabled: Boolean) {
    FormSection(title = "Payment") {
        OutlinedTextField(
            value = model.address,
            onValueChange = { model.address = it },
            label = { Text("Dash address") },
            singleLine = true,
            enabled = enabled,
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
            ),
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.address"),
        )
        OutlinedTextField(
            value = if (model.sendAll) "" else model.amountText,
            onValueChange = { model.amountText = it },
            label = { Text(if (model.sendAll) "Everything, less the fee" else "Amount (DASH)") },
            singleLine = true,
            enabled = enabled && !model.sendAll,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.amount"),
        )
        ToggleRow("Send everything", model.sendAll, enabled, "signedPayment.sendAll") { model.sendAll = it }
        OutlinedTextField(
            value = model.opReturnText,
            onValueChange = { model.opReturnText = it },
            label = { Text("OP_RETURN text (optional)") },
            singleLine = true,
            enabled = enabled,
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.opReturn"),
        )
        ToggleRow("Keep the output order", model.preserveOutputOrder, enabled, "signedPayment.preserveOutputOrder") {
            model.preserveOutputOrder = it
        }
        ToggleRow("Change to the first input", model.changeToFirstInput, enabled, "signedPayment.changeToFirstInput") {
            model.changeToFirstInput = it
        }
        Note("The OP_RETURN text is public on the chain.")
    }
}

/** The payment that is signed and not sent, and what can be done with it. */
@Composable
private fun SignedSection(
    model: SignedCorePaymentViewModel,
    sending: PaymentFormViewModel,
    signed: SignedCorePaymentHandle,
    onCopy: (String) -> Unit,
) {
    FormSection(title = "Signed, Not Sent") {
        SelectionContainer {
            Text(
                signed.txid,
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                modifier = Modifier.testTag("signedPayment.txid"),
            )
        }
        LabeledContent("Fee", formatDuffs(signed.feeDuffs), modifier = Modifier.testTag("signedPayment.fee"))
        if (signed.deliverableDuffs > 0) {
            LabeledContent(
                "Recipient gets",
                formatDuffs(signed.deliverableDuffs),
                modifier = Modifier.testTag("signedPayment.deliverable"),
            )
        }
        OutlinedButton(
            onClick = { onCopy(signed.rawTxHex) },
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.copyRaw"),
        ) { Text("Copy Signed Transaction (hex)") }
        SubmitButton(
            text = "Broadcast",
            isLoading = sending.isSubmitting,
            enabled = sending.permitsPayment && !model.isWorking,
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.broadcast"),
        ) { model.broadcast()?.let { broadcast -> sending.submit(pay = broadcast) } }
        OutlinedButton(
            onClick = model::release,
            enabled = !sending.isSubmitting && !model.isWorking,
            modifier = Modifier.fillMaxWidth().testTag("signedPayment.release"),
        ) { Text("Release Without Sending") }
        Note("Leaving this screen releases it too. Once copied, whoever has the signed transaction can send it.")
    }
}

@Composable
private fun ToggleRow(
    label: String,
    checked: Boolean,
    enabled: Boolean,
    tag: String,
    onCheckedChange: (Boolean) -> Unit,
) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
        Switch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            enabled = enabled,
            modifier = Modifier.testTag(tag),
        )
    }
}

@Composable
private fun Note(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
