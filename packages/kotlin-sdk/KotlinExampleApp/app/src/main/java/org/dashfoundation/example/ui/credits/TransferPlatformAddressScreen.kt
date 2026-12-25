package org.dashfoundation.example.ui.credits

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationCredit
import org.dashfoundation.dashsdk.wallet.transferWithP2pqkh
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.hexToBytes

/**
 * Wallet-signed transfer of Platform-address (DIP-17) credits — port of
 * `TransferPlatformAddressView.swift` (ADDR-02). Drives [transferWithP2pqkh]:
 * Rust draws from the account's post-quantum (P2PQKH) addresses as well as
 * its P2PKH ones, and owns input selection, the fee, nonces and signing; no
 * private key is entered. This screen only picks the source account, the
 * destination ([PlatformDestinationSection]) and the amount.
 *
 * The submit gate counts balances `>= minInput` (the Rust Auto selector
 * drops sub-minimum dust) and requires the amount `>= minOutput` (DPP
 * rejects a sub-minimum output). Both floors come from
 * [ManagedPlatformWallet.minAmounts] (version-locked, resolved on appear);
 * an unresolved floor keeps the gate CLOSED rather than substituting a
 * default, mirroring the Swift view's safe pattern.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TransferPlatformAddressScreen(walletIdHex: String, navController: NavHostController) {
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(walletId)
    val scope = rememberCoroutineScope()

    // Version-locked floors (resolved once on appear; null = gate closed).
    var minAmounts by remember { mutableStateOf<ManagedPlatformWallet.MinAmounts?>(null) }
    LaunchedEffect(wallet) {
        minAmounts = wallet?.let { runCatching { it.minAmounts() }.getOrNull() }
    }
    val minInput = minAmounts?.minInput
    val minOutput = minAmounts?.minOutput

    // Source accounts = the accounts holding spendable credits (>= minInput),
    // on P2PKH and post-quantum addresses. The first is preselected.
    val sourceAccounts = rememberPlatformAccountFunds(walletId, minInput)
    var sourceAccountIndex by remember { mutableStateOf<Int?>(null) }
    LaunchedEffect(sourceAccounts) {
        if (sourceAccountIndex == null) sourceAccountIndex = sourceAccounts.firstOrNull()?.accountIndex
    }
    val source = sourceAccounts.firstOrNull { it.accountIndex == sourceAccountIndex }
    val spendable = source?.total ?: 0L

    val destinationForm = rememberPlatformDestinationForm(walletId, sourceAccountIndex)
    var amountText by rememberSaveable { mutableStateOf("") }
    var isSubmitting by remember { mutableStateOf(false) }
    var submitGeneration by remember { mutableStateOf(0) }
    var error by remember { mutableStateOf<String?>(null) }
    // The last failed transfer as Rust classed it. While it may have gone
    // through, the form offers no second one.
    var failure by remember { mutableStateOf<PaymentFailure?>(null) }
    var done by remember { mutableStateOf(false) }

    val amount = amountText.toLongOrNull()
    val destination = destinationForm.destination
    val amountOk = amount != null && amount > 0 &&
        minOutput != null && amount >= minOutput && amount <= spendable
    val canSubmit = PaymentFailure.permitsFreshPayment(failure) && wallet != null && manager != null && sourceAccountIndex != null &&
        destination != null && amountOk && minInput != null

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Transfer Platform Credits") },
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
            FormSection(title = "Source Account") {
                if (sourceAccounts.isEmpty()) {
                    Text(
                        if (minInput == null) "Resolving minimum amounts…"
                        else "No platform account with a spendable balance. Sync first.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    sourceAccounts.forEach { funds ->
                        val index = funds.accountIndex
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .selectable(
                                    selected = sourceAccountIndex == index,
                                    onClick = { sourceAccountIndex = index },
                                )
                                .padding(vertical = 4.dp)
                                .testTag("transferPlatform.account.$index"),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                RadioButton(
                                    selected = sourceAccountIndex == index,
                                    onClick = { sourceAccountIndex = index },
                                )
                                Text("Account $index — ${formatCredits(funds.total)}")
                            }
                        }
                    }
                    PostQuantumPart(source, "transferPlatform")
                }
            }

            PlatformDestinationSection(destinationForm, tagPrefix = "transferPlatform")

            FormSection(title = "Amount") {
                OutlinedTextField(
                    value = amountText,
                    onValueChange = { amountText = it.filter(Char::isDigit) },
                    label = { Text("Amount (credits)") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth().testTag("transferPlatform.amount"),
                )
                if (minOutput != null) {
                    LabeledContent("Minimum", formatCredits(minOutput))
                }
                LabeledContent("Spendable", formatCredits(spendable))
            }

            if (done) {
                Text(
                    "Transfer submitted.",
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.testTag("transferPlatform.done"),
                )
            }

            failure?.takeIf { it.holdsSlot }?.let {
                PaymentHoldSection("Transfer on hold", it, testTagPrefix = "transferPlatform") { failure = null }
            }

            SubmitButton(
                text = "Transfer Credits",
                isLoading = isSubmitting,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag("transferPlatform.submit"),
            ) {
                if (!PaymentFailure.permitsFreshPayment(failure)) return@SubmitButton
                val mgr = manager ?: return@SubmitButton
                val w = wallet ?: return@SubmitButton
                val acct = sourceAccountIndex ?: return@SubmitButton
                val to = destination ?: return@SubmitButton
                val amt = amount ?: return@SubmitButton
                isSubmitting = true
                val generation = ++submitGeneration
                scope.launch {
                    try {
                        w.transferWithP2pqkh(
                            accountIndex = acct,
                            inputs = null,
                            destinations = listOf(PlatformAddressDestinationCredit(to, amt)),
                            signerHandle = mgr.signerHandle,
                            resolverHandle = mgr.mnemonicResolverHandle,
                        )
                        if (generation == submitGeneration) done = true
                    } catch (e: Exception) {
                        if (generation == submitGeneration) {
                            failure = PaymentFailure.keptAfter(failure, e)
                            error = PaymentFailure.ofPayment(e)?.message ?: e.message ?: "Transfer failed"
                        }
                    } finally {
                        if (generation == submitGeneration) isSubmitting = false
                    }
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}
