package org.dashfoundation.example.ui.transitions

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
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
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.identity.AppTransitionReview
import org.dashfoundation.dashsdk.identity.ParsedBatchedTransition
import org.dashfoundation.dashsdk.identity.ParsedStateTransition
import org.dashfoundation.dashsdk.identity.ParsedStateTransitionKind
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.transitions.SignedAppTransitionStore
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ConfirmedReleaseButton
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.contracts.moderation.BidiControls
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/** [AppTransitionCalls] over the SDK, for the wallet selected when a button is pressed. */
private class WalletAppTransitionCalls(
    private val manager: PlatformWalletManager,
    private val wallet: ManagedPlatformWallet,
) : AppTransitionCalls {
    override val walletIdHex: String get() = wallet.walletId.toHex()
    override suspend fun review(transition: ByteArray) = manager.appTransitions.review(wallet.handle, transition)
    override suspend fun sign(transition: ByteArray, expectedKeyId: Int, expectedHash: ByteArray) =
        manager.appTransitions.sign(wallet.handle, transition, expectedKeyId, expectedHash)
    override suspend fun submit(signedBytes: ByteArray, mayHaveBeenSent: Boolean) =
        manager.appTransitions.submit(wallet.handle, signedBytes, mayHaveBeenSent)
    override suspend fun refreshIdentity(identityId: ByteArray) =
        manager.identityUpdates.refreshIdentity(wallet.handle, identityId)
}

/**
 * Developer screen for a state transition an app built (ID-44): paste its
 * unsigned bytes, review what it asks for and which key would sign, sign it,
 * and submit it. Stands in for the App Connect `dashpay://sign` request, whose
 * URI, expiry and approval the host wallet owns.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
@Suppress("LongMethod")
fun AppTransitionScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val currentManager = manager
    val viewModel = currentManager?.let { appTransitionViewModel(container.signedAppTransitionStore, it.network.ffiValue) }
    // The signature and the broadcast answer to this entry: stay for them.
    val isRunning = viewModel?.running != null
    BackHandler(enabled = isRunning) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("App Transition") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !isRunning) {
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
            if (currentManager == null || viewModel == null) {
                Text("No wallet is loaded on this network.", modifier = Modifier.testTag("appTransition.noWallet"))
            } else {
                AppTransitionContent(currentManager, viewModel)
            }
        }
    }
}

@Composable
private fun appTransitionViewModel(store: SignedAppTransitionStore, networkRaw: Int): AppTransitionViewModel = viewModel(
    key = "appTransition.$networkRaw",
    factory = viewModelFactory { initializer { AppTransitionViewModel(store, networkRaw) } },
)

@Composable
private fun AppTransitionContent(manager: PlatformWalletManager, viewModel: AppTransitionViewModel) {
    val container = LocalAppContainer.current
    val networkRaw = manager.network.ffiValue
    val wallets by manager.wallets.collectAsStateWithLifecycle()
    val rows by remember(networkRaw) { container.database.walletDao().observeByNetwork(networkRaw) }
        .collectEachAsStateWithLifecycle(initialValue = emptyList<WalletEntity>())
    var pickedWallet by rememberSaveable { mutableStateOf<String?>(null) }
    val stored = viewModel.stored
    // A signed transition is submitted through the wallet that signed it.
    val walletIdHex = stored?.walletIdHex ?: pickedWallet?.takeIf { it in wallets } ?: wallets.keys.minOrNull()
    val calls: () -> AppTransitionCalls? = {
        walletIdHex?.let { manager.wallets.value[it] }?.let { WalletAppTransitionCalls(manager, it) }
    }
    val walletLabel: (String) -> String = { id ->
        rows.firstOrNull { it.walletId.toHex() == id }?.name ?: "Wallet ${id.take(8)}"
    }

    if (stored == null) {
        FormSection(title = "Unsigned Transition") {
            if (wallets.size > 1 && walletIdHex != null) {
                AccessiblePicker(
                    label = "Wallet",
                    options = wallets.keys.sorted(),
                    selected = walletIdHex,
                    optionLabel = walletLabel,
                    testTag = "appTransition.wallet",
                    enabled = viewModel.running == null,
                ) { pickedWallet = it }
            }
            OutlinedTextField(
                value = viewModel.bytesText,
                onValueChange = viewModel::editBytes,
                label = { Text("Bytes (hex or base64)") },
                enabled = viewModel.acceptsNew,
                maxLines = 6,
                textStyle = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                modifier = Modifier.fillMaxWidth().testTag("appTransition.bytes"),
            )
            SubmitButton(
                text = "Review",
                isLoading = viewModel.running == AppTransitionViewModel.Step.REVIEW,
                enabled = viewModel.acceptsNew && viewModel.bytesText.isNotBlank() && walletIdHex != null,
                modifier = Modifier.fillMaxWidth().testTag("appTransition.review"),
            ) { calls()?.let(viewModel::review) }
        }
        viewModel.review?.let { review ->
            AppTransitionSummary(review)
            SubmitButton(
                text = "Sign",
                isLoading = viewModel.running == AppTransitionViewModel.Step.SIGN,
                enabled = viewModel.acceptsNew,
                modifier = Modifier.fillMaxWidth().testTag("appTransition.sign"),
            ) { calls()?.let(viewModel::sign) }
        }
    } else {
        FormSection(title = "Signed Transition") {
            LabeledContent("Kind", stored.kindName)
            LabeledContent("Identity", Base58.encode(stored.ownerIdHex.hexToBytes()))
            LabeledContent("Wallet", walletLabel(stored.walletIdHex))
            LabeledContent(
                "Transaction id", stored.transactionIdHex, modifier = Modifier.testTag("appTransition.transactionId"),
            )
            Text(
                if (stored.mayHaveBeenSent) {
                    "It may have been sent. Submitting sends the same bytes and reads their result."
                } else {
                    "Signed and stored on this device. It has not been sent."
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("appTransition.sentState"),
            )
            SubmitButton(
                text = if (stored.mayHaveBeenSent) "Submit the Same Bytes Again" else "Submit",
                isLoading = viewModel.running == AppTransitionViewModel.Step.SUBMIT,
                enabled = viewModel.running == null && stored.walletIdHex in wallets,
                modifier = Modifier.fillMaxWidth().testTag("appTransition.submit"),
            ) { calls()?.let(viewModel::submit) }
            ConfirmedReleaseButton(
                testTag = "appTransition.forget",
                label = "Forget this transition",
                dialogTitle = "Forget the signed transition?",
                dialogText = if (stored.mayHaveBeenSent) {
                    "It may have reached Platform and can still execute. Forget it only once you know its " +
                        "outcome: signing another one for the same change could make the change twice."
                } else {
                    "It has not been sent. The signed bytes are deleted from this device."
                },
                enabled = viewModel.running == null,
                onRelease = viewModel::forget,
            )
        }
    }
    viewModel.result?.let {
        Text(
            it.text,
            style = MaterialTheme.typography.bodyMedium,
            color = if (it.isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
            modifier = Modifier.testTag("appTransition.result"),
        )
    }
    viewModel.error?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("appTransition.error"),
        )
    }
    if (viewModel.loadFailed) {
        SubmitButton(
            text = "Read It Again",
            isLoading = false,
            enabled = viewModel.running == null,
            modifier = Modifier.fillMaxWidth().testTag("appTransition.reload"),
            onClick = viewModel::load,
        )
        ConfirmedReleaseButton(
            testTag = "appTransition.discardUnreadable",
            label = "Discard the stored transition",
            dialogTitle = "Discard the stored transition?",
            dialogText = "It cannot be read, so this app cannot say what it was or whether it was sent. It may have " +
                "reached Platform and can still execute: signing another one for the same change could make the " +
                "change twice.",
            enabled = viewModel.running == null,
            onRelease = viewModel::discardUnreadable,
        )
    }
}

/** What the reviewed transition asks for and the key that would sign it. */
@Composable
internal fun AppTransitionSummary(review: AppTransitionReview) {
    FormSection(title = "What It Asks For", modifier = Modifier.testTag("appTransition.summary")) {
        appTransitionSummaryRows(review).forEach { (label, value) -> LabeledContent(label, value) }
        if (review.signingKey.securityLevel == SecurityLevel.MASTER) {
            Text(
                "This is signed with the identity's MASTER key, which can change every other key.",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("appTransition.masterWarning"),
            )
        }
        appTransitionDetails(review.summary).forEach {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                modifier = Modifier.padding(top = 8.dp).testTag("appTransition.details"),
            )
        }
    }
}

/** The review's fields, in the order shown. */
internal fun appTransitionSummaryRows(review: AppTransitionReview): List<Pair<String, String>> = buildList {
    val summary = review.summary
    val key = review.signingKey
    add("Kind" to summary.kindName)
    add("Identity" to Base58.encode(review.ownerId))
    add("Signing key" to "#${key.id.toUInt()}, ${key.purpose}, ${key.securityLevel}, ${key.keyType}")
    if (summary.userFeeIncrease != 0) add("Fee increase" to "${summary.userFeeIncrease} %")
    when (val kind = summary.kind) {
        is ParsedStateTransitionKind.CreditTransfer -> {
            add("Recipient" to Base58.encode(kind.recipientId))
            add("Amount" to "${kind.amount} credits")
        }
        is ParsedStateTransitionKind.IdentityUpdate -> {
            kind.addPublicKeys.forEach {
                add("Adds key #${it.keyId}" to "${it.purpose}, ${it.securityLevel}, ${it.keyType}")
            }
            if (kind.disablePublicKeyIds.isNotEmpty()) {
                add("Disables keys" to kind.disablePublicKeyIds.joinToString { "#$it" })
            }
        }
        is ParsedStateTransitionKind.DataContractCreate -> {
            add("Contract" to Base58.encode(kind.contract.contractId))
            add("Document types" to kind.contract.documentTypeNames.joinToString())
        }
        is ParsedStateTransitionKind.DataContractUpdate -> {
            add("Contract" to Base58.encode(kind.contract.contractId))
            add("Document types" to kind.contract.documentTypeNames.joinToString())
        }
        is ParsedStateTransitionKind.Batch -> kind.transitions.forEachIndexed { index, transition ->
            add("${index + 1}. ${transition.action}" to batchedText(transition))
        }
        ParsedStateTransitionKind.Other -> Unit
    }
    add("Hash" to review.transitionHash.toHex())
}

private fun batchedText(transition: ParsedBatchedTransition): String {
    val subject = when (transition) {
        is ParsedBatchedTransition.Document ->
            "${BidiControls.visible(transition.documentType)} document ${Base58.encode(transition.documentId)}"
        is ParsedBatchedTransition.Token -> "token ${Base58.encode(transition.tokenId)}"
        is ParsedBatchedTransition.FeeShares -> "fee shares" + transition.shares?.let { " ($it)" }.orEmpty()
    }
    return listOfNotNull(
        subject,
        "contract ${Base58.encode(transition.dataContractId)}",
        transition.amount?.let { "amount $it" },
        (transition as? ParsedBatchedTransition.Token)?.tokenCount?.let { "$it tokens" },
        transition.recipientId?.let { "other identity ${Base58.encode(it)}" },
    ).joinToString(", ")
}

/**
 * The text that must be on screen before approval because the fields above do
 * not cover it: the transition's own, and that of each incomplete batch row.
 */
internal fun appTransitionDetails(summary: ParsedStateTransition): List<String> = buildList {
    summary.details?.let(::add)
    (summary.kind as? ParsedStateTransitionKind.Batch)?.transitions?.forEachIndexed { index, transition ->
        transition.details?.let { add("${index + 1}. $it") }
    }
}.map(BidiControls::visible)
