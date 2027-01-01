package org.dashfoundation.example.ui.funding

import androidx.activity.compose.BackHandler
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
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.credits.OwnRecipientActions
import org.dashfoundation.example.ui.credits.OwnRecipientAsking
import org.dashfoundation.example.ui.credits.paymentFormViewModel
import org.dashfoundation.example.ui.credits.rememberManagedWalletFor
import org.dashfoundation.example.ui.credits.rememberOwnRecipient
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.PlatformRecipientInput
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.parseDashToCredits
import org.dashfoundation.example.util.parseDashToDuffs
import org.dashfoundation.example.util.truncateMiddle

/**
 * A payment from Core to someone else's Platform address: what the payee
 * gets, and the larger amount that is locked for it, whose rest less the fee
 * comes back to [change], an address of this wallet
 * (← Swift `ExternalAddressPayment`).
 */
internal class ExternalAddressPayment(
    private val payee: PlatformAddressDestination,
    val payeeCredits: Long,
    val lockDuffs: Long,
    val change: OwnFundingTarget,
) {
    /** The payee with its exact credits, then this wallet with what is left. */
    val destinations: List<PlatformAddressDestinationFunding>
        get() = listOf(PlatformAddressDestinationFunding(payee, payeeCredits)) + change.fundings
}

/**
 * The payment the form's fields describe, or null while one is missing. Who
 * can be paid and how large the lock must be is Rust's to refuse, before the
 * lock is built.
 */
internal fun externalAddressPayment(
    payee: PlatformAddressDestination?,
    amountText: String,
    lockText: String,
    change: OwnFundingTarget?,
): ExternalAddressPayment? {
    if (payee == null || change == null || payee == change.destination) return null
    val credits = parseDashToCredits(amountText) ?: return null
    val lock = parseDashToDuffs(lockText) ?: return null
    return ExternalAddressPayment(payee, credits, lock, change)
}

/** Whom a new asset lock for a Platform address pays: this wallet, or someone else. */
@Composable
internal fun FundingModeSection(paysOther: Boolean, enabled: Boolean, onChange: (Boolean) -> Unit) {
    FormSection(title = "Pay") {
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth().testTag("fundExternalAddress.mode")) {
            SegmentedButton(
                selected = !paysOther,
                onClick = { onChange(false) },
                enabled = enabled,
                shape = SegmentedButtonDefaults.itemShape(0, 2),
                modifier = Modifier.testTag("fundExternalAddress.mode.own"),
            ) { Text("My Address") }
            SegmentedButton(
                selected = paysOther,
                onClick = { onChange(true) },
                enabled = enabled,
                shape = SegmentedButtonDefaults.itemShape(1, 2),
                modifier = Modifier.testTag("fundExternalAddress.mode.other"),
            ) { Text("Someone Else's") }
        }
    }
}

/**
 * Pay someone else's Platform address from this wallet's Core balance, over
 * `ManagedPlatformWallet.fundFromAssetLockExternalToDestinations`: what
 * [FundFromAssetLockScreen] shows in place of its own form while the lock is
 * for someone else. Port of the "Someone else's" mode of
 * `FundFromAssetLockPlatformAddressView.swift`.
 *
 * The wallet records the payee with the asset lock before it is sent. A
 * payment that was interrupted is finished from Pending Platform Top Ups,
 * only to that payee (`ADDR-19`), and never paid again from here: an outcome
 * that is not known holds the form until the user released it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun FundExternalAddressScreen(walletIdHex: String, navController: NavHostController, onPayOwn: () -> Unit) {
    val container = LocalAppContainer.current
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val network by LocalAppState.current.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(walletId)
    val sending = paymentFormViewModel()

    var addressText by rememberSaveable { mutableStateOf("") }
    var amountText by rememberSaveable { mutableStateOf("") }
    var lockText by rememberSaveable { mutableStateOf("") }
    var confirming by remember { mutableStateOf<ExternalAddressPayment?>(null) }

    val payee = remember(addressText, network) { PlatformRecipientInput.destination(addressText, network) }
    val ownRecipient = rememberOwnRecipient(walletId)
    val rows by remember(walletIdHex) {
        container.database.platformAddressDao().observeByWallet(walletId)
    }.collectAsStateWithLifecycle(initialValue = emptyList())
    val change = remember(ownRecipient.recipient, rows) { OwnFundingTarget.of(ownRecipient.recipient, rows) }
    val payment = externalAddressPayment(payee, amountText, lockText, change)

    // Leaving would drop the outcome of a running payment.
    BackHandler(enabled = sending.isSubmitting) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Payment to Someone Else") },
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
            FundingModeSection(paysOther = true, enabled = !sending.isSubmitting && sending.failure?.holdsSlot != true) {
                if (!it) onPayOwn()
            }
            FormSection(title = "Recipient") {
                val invalid = addressText.isNotBlank() && payee == null
                OutlinedTextField(
                    value = addressText,
                    onValueChange = { addressText = it },
                    label = { Text("Someone else's Platform address") },
                    singleLine = true,
                    enabled = !sending.isSubmitting,
                    isError = invalid,
                    supportingText = { if (invalid) Text("Not a Platform address of this network") },
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        autoCorrectEnabled = false,
                    ),
                    modifier = Modifier.fillMaxWidth().testTag("fundExternalAddress.address"),
                )
                AmountField(
                    "The recipient gets (DASH)", amountText, !sending.isSubmitting, "fundExternalAddress.amount",
                    reads = parseDashToCredits(amountText) != null,
                ) { amountText = it }
            }
            FormSection(title = "Lock in Total") {
                AmountField(
                    "Amount to lock (DASH)", lockText, !sending.isSubmitting, "fundExternalAddress.lock",
                    reads = parseDashToDuffs(lockText) != null,
                ) { lockText = it }
                Note(
                    "Lock more than the recipient gets: the Platform fee is taken from the rest, and what it leaves " +
                        "goes to an address of this wallet. A lock that is too small is refused with the amount it " +
                        "needs, before anything is sent.",
                )
                ChangeAddress(change, ownRecipient.recipient)
                OwnRecipientActions(ownRecipient, "fundExternalAddress")
            }
            if (sending.isDone) {
                Text(
                    "Paid. The address was credited. Open this screen again to make another payment.",
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.testTag("fundExternalAddress.result"),
                )
            }
            sending.failure?.takeIf { it.holdsSlot }?.let {
                PaymentHoldSection(
                    title = "Payment on hold",
                    failure = it,
                    testTagPrefix = "fundExternalAddress",
                    message = "${it.message}\n\n$FINISH_NOTE",
                    onRelease = sending::release,
                )
            }
            SubmitButton(
                text = "Pay from Core",
                isLoading = sending.isSubmitting,
                enabled = payment != null && wallet != null && manager != null && sending.permitsPayment,
                modifier = Modifier.fillMaxWidth().testTag("fundExternalAddress.submit"),
            ) { confirming = payment }
        }
    }

    confirming?.let { asked ->
        AlertDialog(
            onDismissRequest = { confirming = null },
            title = { Text("Pay this address?") },
            text = {
                Text(
                    "Pay ${formatCreditsExact(asked.payeeCredits)} to ${addressText.trim()}? It cannot be taken back.",
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = null
                        val payer = wallet
                        val current = manager
                        if (payer != null && current != null) {
                            sending.submit {
                                payer.fundFromAssetLockExternalToDestinations(
                                    amountDuffs = asked.lockDuffs,
                                    fundingAccountIndex = 0,
                                    platformAccountIndex = asked.change.accountIndex,
                                    destinations = asked.destinations,
                                    signerHandle = current.signerHandle,
                                    coreSignerHandle = current.mnemonicResolverHandle,
                                    // The wallet records the payee itself: nothing to keep here.
                                    onAssetLockBuilt = {},
                                )
                            }
                        }
                    },
                    modifier = Modifier.testTag("fundExternalAddress.confirm"),
                ) { Text("Pay") }
            },
            dismissButton = { TextButton(onClick = { confirming = null }) { Text("Cancel") } },
        )
    }

    ErrorAlertDialog(message = sending.error, title = "Not confirmed", onDismiss = sending::dismissError)
}

private const val FINISH_NOTE =
    "If the lock was built, it is listed under Identities, Pending Platform Top Ups, and can be finished there, " +
        "only to this recipient."

/** The address of this wallet that gets what the lock has left, or why there is none. */
@Composable
private fun ChangeAddress(change: OwnFundingTarget?, recipient: OwnFundingRecipient) {
    when {
        change != null -> LabeledContent(
            "Rest goes to",
            truncateMiddle(change.text, 14, 8),
            modifier = Modifier.testTag("fundExternalAddress.change"),
        )
        recipient == OwnFundingRecipient.Asking -> OwnRecipientAsking("fundExternalAddress")
        else -> Note("No address of this wallet can take the rest yet. Sync the Platform addresses first.")
    }
}

@Composable
private fun AmountField(
    label: String,
    value: String,
    enabled: Boolean,
    tag: String,
    reads: Boolean,
    onValueChange: (String) -> Unit,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        label = { Text(label) },
        singleLine = true,
        enabled = enabled,
        isError = value.isNotBlank() && !reads,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
        modifier = Modifier.fillMaxWidth().testTag(tag),
    )
}

@Composable
private fun Note(text: String) {
    Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
