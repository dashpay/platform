package org.dashfoundation.example.ui.contracts.moderation

import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractDocumentDeletion
import org.dashfoundation.dashsdk.moderation.ContractDocumentFieldsChange
import org.dashfoundation.dashsdk.moderation.ContractDocumentRestore
import org.dashfoundation.dashsdk.moderation.ContractDocumentTypeModerationOffer
import org.dashfoundation.dashsdk.moderation.ContractModerationReasonInput
import org.dashfoundation.dashsdk.moderation.ContractTeamActionSignature
import org.dashfoundation.dashsdk.moderation.ContractTeamActionStatus
import org.dashfoundation.dashsdk.moderation.ContractUserModerationAction
import org.dashfoundation.dashsdk.moderation.ModeratedContractUser
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.changeContractDocumentFields
import org.dashfoundation.dashsdk.wallet.deleteContractDocument
import org.dashfoundation.dashsdk.wallet.moderateContractUser
import org.dashfoundation.dashsdk.wallet.proposeSettledContractDocumentDeletion
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.holds.RequestHolds
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ConfirmedReleaseButton
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.mayHaveGoneThroughMessage
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.prettyPrintJson

// Moderating a contract's users and documents (DC-11): port of
// `ContractUserModerationSheet.swift` and `ContractDocumentModerationView.swift`
// (SwiftExampleApp/Views/ContractModeration), and the state every write of the
// moderation hub shares. The accessibility identifiers are reused as test tags.

/** What a write of the moderation hub returned: the state its proof shows. */
internal sealed interface ModerationOutcome {
    class Claim(val claimed: ClaimedContractFees) : ModerationOutcome
    class User(val moderated: ModeratedContractUser) : ModerationOutcome

    /** [keptForRestore]: the document as it was is kept on this device. */
    class Deletion(val deletion: ContractDocumentDeletion, val keptForRestore: Boolean) : ModerationOutcome
    class Fields(val change: ContractDocumentFieldsChange) : ModerationOutcome
    class Proposal(val signature: ContractTeamActionSignature) : ModerationOutcome
    class Restore(val restored: ContractDocumentRestore) : ModerationOutcome
    class Approval(val signature: ContractTeamActionSignature) : ModerationOutcome
}

/**
 * The one write the moderation hub runs at a time, kept across a configuration
 * change: it runs in [viewModelScope], so a rotation neither cancels it nor
 * drops its answer. Each write names its [place], the screen and subject it is
 * sent from, which alone shows its outcome.
 *
 * A write that may have been sent holds its place: that place sends nothing
 * more until the user confirmed its release ([release]), also after the screen
 * was left or the app ended ([holds]). It holds display data only, no native
 * handle, and nothing is sent again by itself.
 */
internal class ContractModerationWritesViewModel(private val holds: RequestHolds) : ViewModel() {
    /** The place of the write in flight. */
    var sendingFrom by mutableStateOf<String?>(null)
        private set

    /** Which of its place's writes is in flight, as the place names it. */
    var sendingOperation by mutableStateOf<String?>(null)
        private set
    private var place by mutableStateOf<String?>(null)
    private var outcome by mutableStateOf<ModerationOutcome?>(null)
    private var error by mutableStateOf<String?>(null)
    private var held by mutableStateOf(emptyMap<String, String>())

    /** Shows the holds of an earlier visit. One it cannot read is still found before a write is sent. */
    private val loading = viewModelScope.launch {
        try {
            held = holds.all()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            held = emptyMap()
        }
    }

    /** Counts the writes that ended, so a screen reads its lists again after each. */
    var writesEnded by mutableIntStateOf(0)
        private set

    fun outcome(at: String): ModerationOutcome? = outcome.takeIf { place == at }
    fun error(at: String): String? = error.takeIf { place == at }

    /** Why [at] sends nothing until it is released; null when it is not held. */
    fun hold(at: String): String? = held[at]

    fun canSend(at: String): Boolean = sendingFrom == null && at !in held

    fun isSending(at: String, operation: String): Boolean = sendingFrom == at && sendingOperation == operation

    fun send(from: String, operation: String, perform: suspend () -> ModerationOutcome) {
        if (!canSend(from)) return
        sendingFrom = from
        sendingOperation = operation
        place = from
        outcome = null
        error = null
        viewModelScope.launch {
            try {
                loading.join()
                if (!recordSend(from)) return@launch
                try {
                    outcome = perform()
                    settle(from)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (paymentMayHaveGoneThrough(e)) {
                        val why = mayHaveGoneThroughMessage(e)
                        held = held + (from to why)
                        // Should this fail, the place stays held with the text it was held with.
                        ignoringFailure { holds.keep(from, why) }
                    } else {
                        error = errorMessageWithCode(e) ?: "The request failed."
                        settle(from)
                    }
                }
            } finally {
                sendingFrom = null
                sendingOperation = null
                writesEnded++
            }
        }
    }

    /** Record that [at] is about to send. False when it must not: it is held, or that cannot be recorded. */
    private suspend fun recordSend(at: String): Boolean {
        val earlier = try {
            holds.begin(at)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = "Not sent: the request could not be recorded on this device. ${e.message.orEmpty()}"
            return false
        }
        if (earlier != null) held = held + (at to earlier)
        return earlier == null
    }

    /** The outcome of [at] is known. Should the record stay, the next write finds it and offers its release. */
    private suspend fun settle(at: String) = ignoringFailure { holds.end(at) }

    private suspend fun ignoringFailure(block: suspend () -> Unit) {
        try {
            block()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return
        }
    }

    /** Show why a write of [at] was not sent. */
    fun refuse(at: String, reason: String) {
        place = at
        outcome = null
        error = reason
    }

    /** The user confirmed that the write [at] holds for has been checked. */
    fun release(at: String) {
        viewModelScope.launch {
            try {
                holds.end(at)
                held = held - at
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                refuse(at, "The release could not be recorded on this device. ${e.message.orEmpty()}")
            }
        }
    }

    /** Another screen is shown: the last outcome and error belong to the one left. A hold stays. */
    fun forgetOutcome() {
        if (sendingFrom != null) return
        place = null
        outcome = null
        error = null
    }
}

/** The error and the hold of [place], the hold with its confirmed release. */
@Composable
internal fun ModerationWriteStatus(writes: ContractModerationWritesViewModel, place: String, errorTag: String) {
    writes.error(place)?.let { ModerationMessageRow(ModerationMessageKind.ERROR, it, errorTag) }
    writes.hold(place)?.let { text ->
        ModerationMessageRow(ModerationMessageKind.ERROR, text, "$errorTag.hold")
        ConfirmedReleaseButton(
            testTag = "$errorTag.release",
            label = "Outcome checked: allow another request",
            dialogTitle = "Allow another request?",
            dialogText = "Release only after the contract's lists, records or pots show whether this request " +
                "went through. Another one may otherwise act, and be paid for, twice.",
        ) { writes.release(place) }
    }
}

/** What every document and identity moderation needs, or the reason it cannot be sent. */
internal sealed interface ModerationIds {
    class Ready(
        val moderatorId: ByteArray,
        val contractId: ByteArray,
        val targetId: ByteArray,
        val reason: ContractModerationReasonInput,
    ) : ModerationIds

    data class Refused(val reason: String) : ModerationIds
}

/** Read the typed ids and reason. [targetName] is what the target is called, e.g. "document". */
internal fun moderationIds(
    moderatorId: String,
    contractId: String,
    targetId: String,
    targetName: String,
    reasonText: String,
    reasonDocumentId: String,
): ModerationIds {
    val moderator = Base58.decodeIdentifier(moderatorId)
    val contract = Base58.decodeIdentifier(contractId)
    if (moderator == null || contract == null) {
        return ModerationIds.Refused("The contract or the moderator is not a base58 identifier.")
    }
    val target = Base58.decodeIdentifier(targetId)
        ?: return ModerationIds.Refused("The $targetName id is not a base58 identifier.")
    val typed = reasonDocumentId.trim()
    val reasonDocument = if (typed.isEmpty()) {
        null
    } else {
        Base58.decodeIdentifier(typed)
            ?: return ModerationIds.Refused("The reason document id is not a base58 identifier.")
    }
    return ModerationIds.Ready(moderator, contract, target, ContractModerationReasonInput(reasonText, reasonDocument))
}

/**
 * The end of a suspension of [hoursText] hours from [nowMs], in milliseconds;
 * null while the text is not a whole number of hours above 0 that fits.
 */
internal fun suspendUntilMs(hoursText: String, nowMs: Long): ULong? {
    val hours = hoursText.trim().toLongOrNull()?.takeIf { it in 1..MAX_SUSPEND_HOURS } ?: return null
    return (nowMs + hours * 3_600_000L).toULong()
}

/** About a hundred years: keeps the sum far from overflow. Not a limit of Platform. */
private const val MAX_SUSPEND_HOURS = 876_000L

/** A JSON object naming each changeable field, for the moderator to fill. */
internal fun moderatorFieldsTemplate(fields: List<String>): String =
    prettyPrintJson(JsonObject(fields.associateWith { JsonNull }).toString())

/** Picks who signs, among the identities Rust named; a plain row when there is only one. */
@Composable
internal fun ModeratorPicker(
    moderators: List<Moderator>,
    selected: Moderator,
    label: (String) -> String,
    testTag: String,
    enabled: Boolean,
    onSelect: (Moderator) -> Unit,
) {
    val text: (Moderator) -> String = { moderator ->
        // Name the wallet only when another one holds the same identity.
        val heldTwice = moderators.any {
            it.identityId == moderator.identityId && it.walletIdHex != moderator.walletIdHex
        }
        "${label(moderator.identityId)} (${moderator.offer.role.title})" +
            if (heldTwice) " (wallet ${moderator.walletIdHex.take(8)})" else ""
    }
    if (moderators.size == 1) {
        ModerationFieldRow("Act as", text(selected), modifier = Modifier.testTag(testTag))
    } else {
        AccessiblePicker(
            label = "Act as",
            options = moderators,
            selected = selected,
            optionLabel = text,
            testTag = testTag,
            enabled = enabled,
            optionTestTag = { "$testTag.${it.id}" },
            onSelected = onSelect,
        )
    }
}

@Composable
private fun ReasonFields(
    text: String,
    documentId: String,
    tagPrefix: String,
    onText: (String) -> Unit,
    onDocumentId: (String) -> Unit,
) {
    OutlinedTextField(
        value = text,
        onValueChange = onText,
        label = { Text("Reason") },
        modifier = Modifier.fillMaxWidth().testTag("$tagPrefix.reasonText"),
    )
    IdField(documentId, "Reason document ID (base58, optional)", "$tagPrefix.reasonDocumentId", onDocumentId)
}

@Composable
private fun IdField(value: String, label: String, testTag: String, onValueChange: (String) -> Unit) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        label = { Text(label) },
        singleLine = true,
        textStyle = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
        modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp).testTag(testTag),
    )
}

internal fun moderateUserPlace(identityId: String) = "user.$identityId"

/**
 * Ban, unban, suspend, unsuspend, warn or clear the warnings of one identity.
 * It offers exactly the moderations Rust lists for the chosen moderator; a
 * target that does not admit one (already banned, protected) is refused by
 * Platform with its consensus code. ← `ContractUserModerationSheet.swift`.
 */
@Composable
internal fun ContractUserModerationContent(
    sdk: Sdk,
    contractId: String,
    targetId: String,
    offers: ModerationOffers,
    label: (String) -> String,
    writes: ContractModerationWritesViewModel,
) {
    val container = LocalAppContainer.current
    val place = moderateUserPlace(targetId)
    val moderators = offers.userModerators
    var moderatorKey by rememberSaveable { mutableStateOf<String?>(null) }
    var pickedAction by rememberSaveable { mutableStateOf<ContractUserModerationAction?>(null) }
    var hoursText by rememberSaveable { mutableStateOf("24") }
    var reasonText by rememberSaveable { mutableStateOf("") }
    var reasonDocumentId by rememberSaveable { mutableStateOf("") }
    val moderator = moderators.firstOrNull { it.id == moderatorKey } ?: moderators.firstOrNull()
    val action = moderator?.offer?.userActions?.let { actions ->
        pickedAction?.takeIf { it in actions } ?: actions.firstOrNull()
    }

    FormSection(title = "Identity") {
        ModerationFieldRow(
            "Target", targetId, monospaced = true,
            modifier = Modifier.testTag("contractModeration.moderate.target"),
        )
    }
    if (moderator == null || action == null) {
        FormSection {
            ModerationMessageRow(
                ModerationMessageKind.EMPTY,
                "No identity of a loaded wallet moderates this contract's lists.",
                "contractModeration.moderate.noModerator",
            )
        }
    } else {
        FormSection(title = "Moderation") {
            ModeratorPicker(
                moderators, moderator, label, "contractModeration.moderate.moderator",
                enabled = writes.sendingFrom == null,
            ) { moderatorKey = it.id }
            AccessiblePicker(
                label = "Action",
                options = moderator.offer.userActions,
                selected = action,
                optionLabel = { it.title },
                testTag = "contractModeration.moderate.action",
                enabled = writes.sendingFrom == null,
                optionTestTag = { "contractModeration.moderate.action.${it.jsonName}" },
            ) { pickedAction = it }
            if (action == ContractUserModerationAction.SUSPEND) {
                val until = suspendUntilMs(hoursText, System.currentTimeMillis())
                OutlinedTextField(
                    value = hoursText,
                    onValueChange = { hoursText = it },
                    label = { Text("Suspend for (hours)") },
                    singleLine = true,
                    isError = until == null,
                    supportingText = {
                        Text(
                            until?.let { "Until ${moderationDate(it.toLong())}" }
                                ?: "Enter a whole number of hours.",
                        )
                    },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.fillMaxWidth().testTag("contractModeration.moderate.suspendUntil"),
                )
            }
            HubFooter(
                "Only the moderations of the lists this contract keeps, and for a seated team only those its " +
                    "declaration grants, are offered.",
            )
        }
        FormSection(title = "Reason") {
            ReasonFields(
                reasonText, reasonDocumentId, "contractModeration.moderate",
                { reasonText = it }, { reasonDocumentId = it },
            )
            HubFooter(
                "Stored with a ban, a suspension and a warning. A seated team must name a reason document its " +
                    "proposal lists.",
            )
        }
        SubmitButton(
            text = "${action.title} Identity",
            isLoading = writes.sendingFrom == place,
            enabled = writes.canSend(place) && (
                action != ContractUserModerationAction.SUSPEND ||
                    suspendUntilMs(hoursText, System.currentTimeMillis()) != null
                ),
            modifier = Modifier.fillMaxWidth().testTag("contractModeration.moderate.send"),
        ) {
            val ids = moderationIds(
                moderator.identityId, contractId, targetId, "target", reasonText, reasonDocumentId,
            )
            val wallet = moderationWallet(container, sdk, moderator.walletIdHex)
            when {
                ids is ModerationIds.Refused -> writes.refuse(place, ids.reason)
                wallet == null -> writes.refuse(place, WALLET_NOT_LOADED)
                ids is ModerationIds.Ready -> {
                    val until = suspendUntilMs(hoursText, System.currentTimeMillis())
                        .takeIf { action == ContractUserModerationAction.SUSPEND }
                    writes.send(place, action.jsonName) {
                        ModerationOutcome.User(
                            wallet.first.moderateContractUser(
                                ids.moderatorId, ids.contractId, ids.targetId, action, until, ids.reason,
                                wallet.second,
                            ),
                        )
                    }
                }
            }
        }
    }
    ModerationWriteStatus(writes, place, "contractModeration.moderate.error")
    (writes.outcome(place) as? ModerationOutcome.User)?.let { outcome ->
        FormSection(title = "Proved Status", modifier = Modifier.testTag("contractModeration.moderate.result")) {
            Text("Moderation accepted", style = MaterialTheme.typography.titleSmall)
            ContractModerationStatusResult(outcome.moderated.status)
        }
    }
}

internal fun moderateDocumentPlace(documentTypeName: String) = "document.$documentTypeName"

private const val DELETE = "delete"
private const val CHANGE_FIELDS = "changeFields"
private const val PROPOSE = "proposeSettledDeletion"

/**
 * Moderate one document of [documentTypeName]: delete it, change the fields the
 * type keeps for its moderators, or propose the deletion of a settled document.
 * A control shows only for what Rust lists. A deletion keeps the document as it
 * was on this device ([ModeratedDocumentArchive]), so the removal records
 * screen can offer to restore it. ← `ContractDocumentModerationView.swift`.
 */
@Composable
@Suppress("LongMethod")
internal fun ContractDocumentModerationContent(
    sdk: Sdk,
    contractId: String,
    documentTypeName: String,
    offers: ModerationOffers,
    label: (String) -> String,
    writes: ContractModerationWritesViewModel,
) {
    val container = LocalAppContainer.current
    val archive = rememberModeratedDocumentArchive()
    val place = moderateDocumentPlace(documentTypeName)
    val moderators = offers.documentModerators(documentTypeName)
    var documentId by rememberSaveable { mutableStateOf("") }
    var moderatorKey by rememberSaveable { mutableStateOf<String?>(null) }
    var reasonText by rememberSaveable { mutableStateOf("") }
    var reasonDocumentId by rememberSaveable { mutableStateOf("") }
    var typedFields by rememberSaveable { mutableStateOf<String?>(null) }
    val moderator = moderators.firstOrNull { it.id == moderatorKey } ?: moderators.firstOrNull()
    val offer = moderator?.offer?.documentType(documentTypeName)

    fun send(
        operation: String,
        perform: suspend (ManagedPlatformWallet, ModerationIds.Ready, Long) -> ModerationOutcome,
    ) {
        val signer = moderator ?: return
        val ids = moderationIds(signer.identityId, contractId, documentId, "document", reasonText, reasonDocumentId)
        val wallet = moderationWallet(container, sdk, signer.walletIdHex)
        when {
            ids is ModerationIds.Refused -> writes.refuse(place, ids.reason)
            wallet == null -> writes.refuse(place, WALLET_NOT_LOADED)
            ids is ModerationIds.Ready ->
                writes.send(place, operation) { perform(wallet.first, ids, wallet.second) }
        }
    }

    FormSection(title = "Document") {
        IdField(documentId, "Document ID (base58)", "contractModeration.document.documentId") { documentId = it }
    }
    if (moderator == null || offer == null) {
        FormSection {
            ModerationMessageRow(
                ModerationMessageKind.EMPTY,
                "No identity of a loaded wallet may moderate $documentTypeName documents.",
                "contractModeration.document.noModerator",
            )
        }
    } else {
        FormSection(title = "Moderator and Reason") {
            ModeratorPicker(
                moderators, moderator, label, "contractModeration.document.moderator",
                enabled = writes.sendingFrom == null,
            ) { moderatorKey = it.id }
            ReasonFields(
                reasonText, reasonDocumentId, "contractModeration.document",
                { reasonText = it }, { reasonDocumentId = it },
            )
            HubFooter("A seated team must name a reason document its proposal lists.")
        }
        val fieldsJson = typedFields ?: moderatorFieldsTemplate(offer.changeableFields)
        DocumentModerationActions(
            offer = offer,
            canSend = writes.canSend(place) && documentId.isNotBlank(),
            isSending = { writes.isSending(place, it) },
            fieldsJson = fieldsJson,
            onFieldsJson = { typedFields = it },
            onDelete = {
                send(DELETE) { wallet, ids, signer ->
                    val deletion = wallet.deleteContractDocument(
                        ids.moderatorId, ids.contractId, documentTypeName, ids.targetId, ids.reason, signer,
                    )
                    val kept = withContext(Dispatchers.IO) {
                        deletion.documentData?.let {
                            archive.save(it, contractId, documentTypeName, deletion.documentId)
                        } ?: false
                    }
                    ModerationOutcome.Deletion(deletion, kept)
                }
            },
            onChangeFields = {
                send(CHANGE_FIELDS) { wallet, ids, signer ->
                    ModerationOutcome.Fields(
                        wallet.changeContractDocumentFields(
                            ids.moderatorId, ids.contractId, documentTypeName, ids.targetId, fieldsJson,
                            ids.reason, signer,
                        ),
                    )
                }
            },
            onPropose = {
                send(PROPOSE) { wallet, ids, signer ->
                    ModerationOutcome.Proposal(
                        wallet.proposeSettledContractDocumentDeletion(
                            ids.moderatorId, ids.contractId, documentTypeName, ids.targetId, ids.reason, signer,
                        ),
                    )
                }
            },
        )
    }
    ModerationWriteStatus(writes, place, "contractModeration.document.error")
    DocumentModerationResult(writes.outcome(place))
}

/** The deletion, field change and settled deletion Rust offers the moderator on this type. */
@Composable
@Suppress("LongParameterList")
internal fun DocumentModerationActions(
    offer: ContractDocumentTypeModerationOffer,
    canSend: Boolean,
    isSending: (operation: String) -> Boolean,
    fieldsJson: String,
    onFieldsJson: (String) -> Unit,
    onDelete: () -> Unit,
    onChangeFields: () -> Unit,
    onPropose: () -> Unit,
) {
    if (offer.delete) {
        FormSection(title = "Delete") {
            SubmitButton(
                text = "Delete Document",
                isLoading = isSending(DELETE),
                enabled = canSend,
                modifier = Modifier.fillMaxWidth().testTag("contractModeration.document.delete"),
                onClick = onDelete,
            )
            HubFooter(
                offer.deleteWithinSeconds?.let {
                    "Platform refuses a document last modified more than $it seconds ago: it is settled."
                } ?: "The type sets no window.",
            )
        }
    }
    if (offer.changeableFields.isNotEmpty()) {
        FormSection(title = "Change Moderator Fields") {
            Text(
                "Fields: ${offer.changeableFields.joinToString(", ")}",
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("contractModeration.document.changeableFields"),
            )
            OutlinedTextField(
                value = fieldsJson,
                onValueChange = onFieldsJson,
                textStyle = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                minLines = 3,
                modifier = Modifier.fillMaxWidth().testTag("contractModeration.document.fieldsJSON"),
            )
            SubmitButton(
                text = "Change Fields",
                isLoading = isSending(CHANGE_FIELDS),
                enabled = canSend,
                modifier = Modifier.fillMaxWidth().testTag("contractModeration.document.changeFields"),
                onClick = onChangeFields,
            )
            HubFooter("A JSON object of the fields to set; null removes a field.")
        }
    }
    offer.settledDeletion?.let { rule ->
        FormSection(title = "Settled Deletion") {
            SubmitButton(
                text = "Propose Settled Deletion",
                isLoading = isSending(PROPOSE),
                enabled = canSend,
                modifier = Modifier.fillMaxWidth().testTag("contractModeration.document.proposeSettledDeletion"),
                onClick = onPropose,
            )
            HubFooter(
                "The seated team deletes a settled document together: ${rule.approvals} approval(s)" +
                    (if (rule.leader) ", the leader's among them" else "") +
                    ". The proposal is this member's approval.",
            )
        }
    }
}

@Composable
private fun DocumentModerationResult(outcome: ModerationOutcome?) {
    when (outcome) {
        is ModerationOutcome.Deletion ->
            FormSection(title = "Deleted", modifier = Modifier.testTag("contractModeration.document.deleteResult")) {
                Text("Document deleted", style = MaterialTheme.typography.titleSmall)
                outcome.deletion.removal?.let { ContractDocumentRemovalRow(it) }
                    ?: HubFooter("The type keeps no removal record.")
                HubFooter(
                    if (outcome.keptForRestore) {
                        "The document as it was is kept on this device for restore."
                    } else {
                        "The document's bytes could not be kept on this device, so a restore will not be " +
                            "possible from this device."
                    },
                )
            }
        is ModerationOutcome.Fields ->
            FormSection(
                title = "Changed Document",
                modifier = Modifier.testTag("contractModeration.document.changeResult"),
            ) {
                Text("Fields changed", style = MaterialTheme.typography.titleSmall)
                ModerationFieldRow("Document", outcome.change.documentId, monospaced = true)
                outcome.change.revision?.let { ModerationFieldRow("Revision", "$it") }
                Text(
                    BidiControls.visible(outcome.change.documentJson),
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                )
            }
        is ModerationOutcome.Proposal ->
            FormSection(
                title = "Team Action",
                modifier = Modifier.testTag("contractModeration.document.proposalResult"),
            ) {
                ModerationFieldRow("Action ID", outcome.signature.actionId, monospaced = true)
                ModerationFieldRow(
                    "Status",
                    if (outcome.signature.status == ContractTeamActionStatus.CLOSED) {
                        "Closed: the document is deleted"
                    } else {
                        "Active: other members must approve"
                    },
                )
            }
        else -> Unit
    }
}

@Composable
internal fun rememberModeratedDocumentArchive(): ModeratedDocumentArchive {
    val context: Context = LocalContext.current.applicationContext
    return remember(context) { ModeratedDocumentArchive.inFilesDir(context.filesDir) }
}

/** The hub's **Moderate** section: who of the loaded wallets moderates the contract. */
@Composable
internal fun ModerateSection(
    answers: WalletAnswers<*>?,
    offers: ModerationOffers,
    isLoading: Boolean,
    label: (String) -> String,
    onDocuments: (documentTypeName: String) -> Unit,
    onReload: () -> Unit,
) {
    FormSection(title = "Moderate") {
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val error = answers?.errorText
            when {
                isLoading -> ModerationMessageRow(
                    ModerationMessageKind.LOADING, "Asking who may moderate…", "contractModeration.offer.loading",
                )
                error != null -> ModerationMessageRow(
                    ModerationMessageKind.ERROR,
                    "Could not ask who may moderate: $error",
                    "contractModeration.offer.error",
                )
                offers.noLinkedWallet -> ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "No wallet linked to an identity on this network was found in this app, so no wallet was " +
                        "asked who may moderate this contract.",
                    "contractModeration.offer.noWallet",
                )
                offers.nobodyModerates -> ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "No identity of a loaded wallet moderates this contract.",
                    "contractModeration.offer.none",
                )
            }
            if (!isLoading && (answers?.unloaded ?: 0) > 0) {
                ModerationMessageRow(
                    ModerationMessageKind.ERROR,
                    "Wallets holding identities on this network that are not loaded and were not asked: " +
                        "${answers?.unloaded}.",
                    "contractModeration.offer.unloadedWallets",
                )
            }
            offers.moderators.forEach { moderator ->
                Column(
                    modifier = Modifier
                        .semantics(mergeDescendants = true) {}
                        .testTag("contractModeration.offer.moderator.${moderator.identityId}"),
                ) {
                    ModerationFieldRow(moderator.offer.role.title, label(moderator.identityId), monospaced = true)
                    if (moderator.offer.userActions.isNotEmpty()) {
                        HubFooter(moderator.offer.userActions.joinToString(", ") { it.title })
                    }
                }
            }
            offers.documentTypeNames.forEach { name ->
                HubLink("Moderate $name Documents", "contractModeration.documentLink.$name") { onDocuments(name) }
            }
            androidx.compose.material3.TextButton(
                onClick = onReload,
                enabled = !isLoading,
                modifier = Modifier.testTag("contractModeration.offer.reload"),
            ) { Text("Ask Again") }
            HubFooter(
                "The identities of the loaded wallets that moderate this contract, as Rust read its declaration " +
                    "and seated team. Identities are moderated from a list row or the identity status screen; " +
                    "Platform still refuses what the target, document or team action does not admit.",
            )
        }
    }
}
