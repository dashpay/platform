package org.dashfoundation.example.ui.tokens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.batch.BatchBuilder
import org.dashfoundation.dashsdk.batch.BatchError
import org.dashfoundation.dashsdk.batch.BatchException
import org.dashfoundation.dashsdk.batch.BatchIntent
import org.dashfoundation.dashsdk.batch.BatchItem
import org.dashfoundation.dashsdk.batch.BatchOutcome
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.executeBatch
import org.dashfoundation.dashsdk.batch.listPendingBatches
import org.dashfoundation.dashsdk.batch.resolvePendingBatch
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.BatchTransactions
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes

/** Keep a submission and its result across rotation. Never automatically retry it. */
class BatchTransactionsViewModel : ViewModel() {
    val transfers = mutableStateListOf<BatchItem.TokenTransfer>()
    var busy by mutableStateOf(false)
        private set
    /** What the last batch that went through handed back. */
    var outcome by mutableStateOf<BatchOutcome?>(null)
        private set
    var failure by mutableStateOf<BatchException?>(null)
        private set
    var unknown by mutableStateOf<String?>(null)
        private set

    var pendingRevision by mutableStateOf(0)
        private set
    var resolving by mutableStateOf(false)
        private set
    var recoveryError by mutableStateOf<String?>(null)
        private set
    val recovered = mutableStateListOf<BatchIntent>()

    val editable get() = !busy && !resolving && outcome == null && failure?.error?.intent == null && unknown == null

    /** Clear the last batch and its items. Offered only by [NewBatchButton]. */
    fun startNewBatch() {
        transfers.clear()
        outcome = null
        failure = null
    }

    fun resolve(manager: PlatformWalletManager, route: BatchTransactions, intentId: String) {
        if (busy || resolving) return
        resolving = true
        recoveryError = null
        viewModelScope.launch {
            try {
                val record = manager.resolvePendingBatch(
                    route.walletIdHex.hexToBytes(), route.identityIdHex.hexToBytes(), intentId,
                )
                if (record.mayStillExecute) {
                    recoveryError = "No proof has settled this batch yet."
                } else {
                    recovered.add(record)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                recoveryError = e.message ?: "Could not resolve the batch."
            } finally {
                pendingRevision++
                resolving = false
            }
        }
    }

    fun submit(manager: PlatformWalletManager, route: BatchTransactions) {
        if (!editable) return
        val batch = BatchBuilder()
        transfers.forEach(batch::add)
        busy = true
        failure = null
        viewModelScope.launch {
            try {
                outcome = manager.executeBatch(
                    route.walletIdHex.hexToBytes(), route.identityIdHex.hexToBytes(), batch.build(),
                )
            } catch (e: CancellationException) {
                unknown = "Submission was interrupted."
                throw e
            } catch (e: BatchException) {
                failure = e
                if (e.mayStillExecute && e.error.intent == null) {
                    unknown = if (e.error is BatchError.Other) {
                        "The batch may already have been sent."
                    } else {
                        e.message.orEmpty()
                    }
                }
            } catch (e: Exception) {
                unknown = e.message.orEmpty()
            } finally {
                pendingRevision++
                busy = false
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BatchTransactionsScreen(route: BatchTransactions, navController: NavHostController) {
    val model: BatchTransactionsViewModel = viewModel()
    val manager by LocalAppContainer.current.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val active = manager?.takeIf { it.network.ffiValue == route.network }
    var contract by rememberSaveable { mutableStateOf("") }
    var position by rememberSaveable { mutableStateOf("0") }
    var recipient by rememberSaveable { mutableStateOf("") }
    var amount by rememberSaveable { mutableStateOf("") }
    var pending by remember(active, route) { mutableStateOf<List<BatchIntent>?>(null) }
    var loadError by remember(active, route) { mutableStateOf<String?>(null) }
    var refresh by remember { mutableStateOf(0) }
    val working = model.busy || model.resolving
    LaunchedEffect(active, route, model.pendingRevision, refresh) {
        if (active == null) return@LaunchedEffect
        loadError = null
        pending = null
        try {
            pending = active.listPendingBatches(route.walletIdHex.hexToBytes(), route.identityIdHex.hexToBytes())
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            loadError = e.message ?: "Could not read pending batches."
        }
    }
    val result = (model.outcome as? BatchOutcome.Available)?.result
    val original = result?.intent ?: model.failure?.error?.intent
    val intent = model.recovered.find { it.intentId == original?.intentId } ?: original
    val warning = when {
        model.unknown != null -> "Outcome unknown. ${model.unknown}"
        model.outcome != null && result == null -> "The batch was sent, but its outcome could not be read."
        intent?.mayStillExecute == true -> "The signed batch may still execute."
        else -> null
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Batch Transactions") },
                navigationIcon = {
                    BatchBackButton(working, warning) { navController.popBackStack() }
                },
            )
        },
    ) { padding ->
        Column(
            Modifier.padding(padding).verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("From ${Base58.encode(route.identityIdHex.hexToBytes())}")
            if (active != null) {
                FormSection("Pending batches") {
                    if (loadError != null) {
                        Warning("Pending batches unavailable. $loadError")
                    } else if (pending == null) {
                        Text("Reading pending batches…")
                    } else if (pending?.isEmpty() == true) {
                        Text("No pending batches for this identity.")
                    }
                    pending.orEmpty().forEach { record ->
                        PendingBatchRow(record, !working) { model.resolve(active, route, it) }
                    }
                    model.recoveryError?.let { Warning(it) }
                    TextButton(enabled = !working, onClick = { refresh++ }) { Text("Refresh") }
                }
                model.recovered.forEach { record ->
                    FormSection("Resolved batch") {
                        Text("Intent ${record.intentId}")
                        when (val state = record.state) {
                            is BatchIntent.State.Included -> Receipt(state.receipt)
                            BatchIntent.State.FirstNonceConsumed -> Text("First nonce consumed. Inclusion is unproved.")
                            else -> Unit
                        }
                    }
                }
            }
            if (model.editable) {
                FormSection("Token transfer") {
                    Input("Contract ID (base58)", "contract", contract) { contract = it }
                    Input("Token position", "position", position) { position = it }
                    Input("Recipient identity (base58)", "recipient", recipient) { recipient = it }
                    Input("Amount in base units", "amount", amount) { amount = it }
                    val index = position.toUShortOrNull()
                    val units = amount.toULongOrNull()
                    TextButton(
                        enabled = contract.isNotBlank() && recipient.isNotBlank() && index != null && units != null,
                        onClick = {
                            if (index != null && units != null) {
                                model.transfers.add(BatchItem.TokenTransfer(contract.trim(), index, units, recipient.trim()))
                                recipient = ""
                                amount = ""
                            }
                        },
                        modifier = Modifier.testTag("batch.add"),
                    ) { Text("Add transfer") }
                }
            }
            FormSection("Transfers in signing order") {
                model.transfers.forEachIndexed { i, transfer ->
                    Text("[$i] ${transfer.amount} units to ${transfer.recipientId}")
                    Text("Contract ${transfer.contractId} · position ${transfer.tokenPosition}")
                    if (model.editable) {
                        TextButton(
                            onClick = { model.transfers.removeAt(i) },
                            modifier = Modifier.testTag("batch.remove.$i"),
                        ) { Text("Remove") }
                    }
                }
                if (model.editable || model.busy) {
                    if (active == null) Text("Connect the signing wallet on the selected network.")
                    Button(
                        enabled = model.editable && active != null && pending != null && model.transfers.isNotEmpty(),
                        onClick = { active?.let { model.submit(it, route) } },
                        modifier = Modifier.fillMaxWidth().testTag("batch.submit"),
                    ) { Text(if (model.busy) "Submitting…" else "Sign and submit batch") }
                }
            }
            warning?.let { Warning(it) }
            NewBatchButton(intent, !working, model::startNewBatch)
            intent?.let {
                FormSection("Signed batch", Modifier.testTag("batch.intent")) {
                    Text("Intent ${it.intentId}")
                    Text("State ${it.state}")
                    it.attempts.forEach { attempt -> Text("${attempt.form} · ${attempt.id}") }
                }
            }
            model.failure?.let { BatchFailure(it.error, it.message) }
            when (val outcome = model.outcome) {
                WalletWriteEvidenceResult.NotWritten -> UnreadableOutcome("The call returned no outcome.")
                is WalletWriteEvidenceResult.Unreadable -> UnreadableOutcome(outcome.reason)
                is BatchOutcome.Available, null -> Unit
            }
            if (result != null) {
                FormSection("Final state at height ${result.metadata.height}", Modifier.testTag("batch.result")) {
                    Text("Guarantee ${result.guarantee}")
                    Text("Owner balance ${result.ownerBalance ?: "unavailable"}")
                    result.items.forEach { item ->
                        Text("[${item.itemIndex}] ${item.kind}", Modifier.testTag("batch.item.${item.itemIndex}"))
                        item.entries.forEach { Text("${it.key} → ${it.state}") }
                    }
                    result.batchEntries.forEach { Text("Batch · ${it.key} → ${it.state}") }
                }
                Receipt(result.receipt)
            }
        }
    }
}

@Composable
internal fun PendingBatchRow(record: BatchIntent, enabled: Boolean, onResolve: (String) -> Unit) {
    Text("Intent ${record.intentId}")
    record.firstContract?.let { Text("First contract $it") }
    record.heldNonces.orEmpty().forEach { Text("Held nonces ${it.first}–${it.last} · ${it.contractId}") }
    record.attempts.forEach { Text("${it.form} · ${it.id}") }
    Warning("The signed batch may still execute.")
    Button(
        enabled = enabled,
        onClick = { onResolve(record.intentId) },
        modifier = Modifier.testTag("batch.resolve.${record.intentId}"),
    ) { Text("Resolve") }
}

/**
 * Goes on to another batch without leaving the page, once [last], the record of
 * the batch signed here, can no longer execute: executed, refused in a block,
 * settled by a resolution or never sent. Nothing is offered before that.
 */
@Composable
internal fun NewBatchButton(last: BatchIntent?, enabled: Boolean, onNewBatch: () -> Unit) {
    if (last == null || last.mayStillExecute) return
    Button(
        enabled = enabled,
        onClick = onNewBatch,
        modifier = Modifier.fillMaxWidth().testTag("batch.newBatch"),
    ) { Text("Start a new batch") }
}

@Composable
internal fun BatchBackButton(busy: Boolean, warning: String?, onLeave: () -> Unit) {
    // Popping this entry discards the signed attempts shown by its ViewModel.
    var confirmExit by rememberSaveable(warning) { mutableStateOf(false) }
    val requestExit = {
        if (warning == null) onLeave() else confirmExit = true
    }
    BackHandler(enabled = busy || warning != null) {
        if (!busy) requestExit()
    }
    IconButton(enabled = !busy, onClick = requestExit) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
    }
    if (confirmExit && warning != null && !busy) {
        AlertDialog(
            onDismissRequest = { confirmExit = false },
            title = { Text("Leave this batch?") },
            text = { Text("$warning Leaving clears this screen. Do not re-sign until resolved.") },
            dismissButton = {
                TextButton(onClick = { confirmExit = false }, modifier = Modifier.testTag("batch.stay")) {
                    Text("Stay")
                }
            },
            confirmButton = {
                TextButton(onClick = onLeave, modifier = Modifier.testTag("batch.acknowledge")) {
                    Text("I understand, leave")
                }
            },
        )
    }
}

@Composable
private fun Input(label: String, tag: String, value: String, onChange: (String) -> Unit) {
    OutlinedTextField(
        value, onChange, label = { Text(label) }, singleLine = true,
        modifier = Modifier.fillMaxWidth().testTag("batch.$tag"),
    )
}

@Composable
private fun Warning(detail: String) {
    Text(
        "$detail Do not re-sign until resolved.",
        Modifier.testTag("batch.unresolved"),
        color = MaterialTheme.colorScheme.error,
    )
}

@Composable
private fun Receipt(receipt: VerifiedTransactionReceipt?) {
    Text(
        receipt?.let { "Verified receipt · block ${it.blockHeight} · code ${it.code} · gas ${it.gasUsed}" }
            ?: "No receipt. Execution is unproved.",
        Modifier.testTag("batch.receipt"),
    )
}

/** A batch that went out with no outcome to show: nothing refused it, so this is not an error. */
@Composable
internal fun UnreadableOutcome(reason: String) {
    FormSection("Sent, outcome not readable", Modifier.testTag("batch.result.unreadable")) {
        Text("The batch was sent and Platform did not refuse it. Only its outcome could not be read.")
        Text(reason.preview())
        Text("The pending batches show whether the wallet still holds it as unresolved.")
    }
}

@Composable
internal fun BatchFailure(error: BatchError, nativeMessage: String?) {
    FormSection("Batch error", Modifier.testTag("batch.error")) {
        when (error) {
            is BatchError.InsufficientBalance -> Text("Insufficient balance. Required ${error.required}, found ${error.found}.")
            is BatchError.Refused -> with(error.refusal) {
                Text(if (provedIncludedPaid) "Proved paid refusal" else "Reported refusal")
                Receipt(receipt)
                Text("Node hints (unverified) · item ${hints.itemIndex ?: "unspecified"} · " +
                    "${hints.consensusKind} ${hints.consensusCode} · ${hints.message}")
            }
            is BatchError.MissingDetail -> {
                Text(if (error.provedIncludedPaid) "Proved paid refusal" else "Refusal details unavailable")
                Receipt(error.receipt)
                Text("Node hints (unverified) · item ${error.itemIndex ?: "unspecified"} · ${error.code} · ${error.message}")
            }
            is BatchError.ExecutionNotProved -> Text("Execution not proved. ${error.message}")
            is BatchError.FailedAfterSigning -> Text(error.underlyingMessage)
            is BatchError.Other -> {
                Text("Unknown batch error (tag ${error.tag})")
                val message = nativeMessage.orEmpty().trim()
                if (message.isNotEmpty()) Text(message.preview())
                if (error.payload.isNotEmpty()) {
                    Text(error.payload.toString().preview())
                } else if (message.isEmpty()) {
                    Text("No further details.")
                }
            }
            is BatchError.UnreadableOutcome -> Text("Unreadable batch outcome. ${error.message}")
            is BatchError.SdkError -> Text(error.message)
        }
    }
}

private fun String.preview(): String {
    val limit = 256
    if (length <= limit) return this
    val end = if (this[limit - 1].isHighSurrogate()) limit - 1 else limit
    return take(end) + "…"
}
