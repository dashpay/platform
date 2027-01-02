package org.dashfoundation.example.ui.contracts.moderation

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractFeePots
import org.dashfoundation.dashsdk.moderation.ContractModerationActionCounts
import org.dashfoundation.dashsdk.moderation.ContractModerationEntry
import org.dashfoundation.dashsdk.moderation.ContractModerationList
import org.dashfoundation.dashsdk.moderation.ContractModerationStatus
import org.dashfoundation.dashsdk.wallet.claimContractFees
import org.dashfoundation.dashsdk.wallet.contractFeeClaimEligibility
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.contracts.feeshares.title
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.truncateMiddle

/** Rows per page of every paged moderation read. */
internal const val MODERATION_PAGE_SIZE: UInt = 20u

/** The place the fee pot claims are sent from. */
private const val FEE_POTS = "feePots"

/**
 * The two fee pots of a contract: the balance of each and its last explicit claim, and, for an
 * identity of a loaded wallet that may claim a pot, a button that pays it out (DC-12). Port of
 * `ContractFeePotsSection.swift`.
 *
 * Who may claim which pot is Rust's answer (`ManagedPlatformWallet.contractFeeClaimEligibility`),
 * asked of each loaded wallet. Whether the pot was already paid out this epoch and how it is
 * split are Platform's: a refusal is shown with its consensus code.
 */
@Composable
@Suppress("LongMethod", "LongParameterList")
internal fun ContractFeePotsSection(
    sdk: Sdk,
    contractId: String,
    isCurrent: () -> Boolean,
    walletIds: List<String>,
    loadedWallets: Set<String>,
    label: (String) -> String,
    writes: ContractModerationWritesViewModel,
) {
    val container = LocalAppContainer.current
    val loader = remember(contractId) { ModerationSingleLoader<ContractFeePots?>() }
    val eligibility = remember(contractId) { WalletAnswersLoader<ContractFeeClaimEligibility>() }
    var reloads by remember { mutableIntStateOf(0) }
    LaunchedEffect(contractId, reloads, writes.writesEnded) {
        loader.reload({ sdk.contractModeration.feePots(contractId) }, isCurrent)
    }
    LaunchedEffect(contractId, walletIds, loadedWallets, reloads, writes.writesEnded) {
        val contractBytes = Base58.decodeIdentifier(contractId) ?: return@LaunchedEffect
        eligibility.reload(walletIds, isCurrent) { walletId ->
            moderationWallet(container, sdk, walletId)?.let { (wallet, _) ->
                suspend { wallet.contractFeeClaimEligibility(contractBytes) }
            }
        }
    }
    val claim: (ContractFeePot, FeePotClaimant) -> Unit = claim@{ pot, claimant ->
        val claimantBytes = Base58.decodeIdentifier(claimant.identityId)
        val contractBytes = Base58.decodeIdentifier(contractId)
        val wallet = moderationWallet(container, sdk, claimant.walletIdHex)
        if (claimantBytes == null || contractBytes == null || wallet == null) {
            writes.refuse(FEE_POTS, WALLET_NOT_LOADED)
            return@claim
        }
        writes.send(FEE_POTS, pot.jsonName) {
            ModerationOutcome.Claim(wallet.first.claimContractFees(claimantBytes, contractBytes, pot, wallet.second))
        }
    }

    FormSection(title = "Fee Pots") {
        FeePotRows(
            contractId = contractId,
            load = loader.load,
            answers = eligibility.answers,
            label = label,
            canClaim = writes.canSend(FEE_POTS),
            isClaiming = { writes.isSending(FEE_POTS, it.jsonName) },
            onClaim = claim,
        )
        eligibility.answers?.errorText?.let {
            ModerationMessageRow(
                ModerationMessageKind.ERROR,
                "Could not ask who may claim: $it",
                "contractModeration.feePots.eligibilityError",
            )
        }
        ModerationWriteStatus(writes, FEE_POTS, "contractModeration.feePots.claimError")
        (writes.outcome(FEE_POTS) as? ModerationOutcome.Claim)?.let { FeeClaimResult(it.claimed, label) }
        TextButton(
            onClick = { reloads++ },
            enabled = !loader.isLoading && !eligibility.isLoading && writes.sendingFrom == null,
            modifier = Modifier.testTag("contractModeration.feePots.reload"),
        ) { Text("Reload") }
        HubFooter(
            "Each pot's balance from the contract's document action fees. The last claim is " +
                "the last explicit claim, at most one per epoch; a membership change of an " +
                "elected team can also pay out the moderators pot without changing it. A claim button " +
                "shows for each identity of a loaded wallet that may claim the pot; Platform refuses a pot " +
                "already paid out this epoch or too small to pay everyone a credit.",
        )
    }
}

/**
 * The pots read and the claim of each. The picked claimants are kept here, and not in the claim
 * controls, which every reload takes off the screen while it runs.
 */
@Composable
@Suppress("LongParameterList")
internal fun FeePotRows(
    contractId: String,
    load: ModerationLoad<ContractFeePots?>,
    answers: WalletAnswers<ContractFeeClaimEligibility>?,
    label: (String) -> String,
    canClaim: Boolean,
    isClaiming: (ContractFeePot) -> Boolean,
    onClaim: (ContractFeePot, FeePotClaimant) -> Unit,
) {
    var picked by rememberSaveable(contractId) { mutableStateOf(emptyMap<ContractFeePot, String>()) }
    when (load) {
        ModerationLoad.Idle, ModerationLoad.Loading -> ModerationMessageRow(
            ModerationMessageKind.LOADING,
            "Loading fee pots…",
            "contractModeration.feePots.loading",
        )
        is ModerationLoad.Failed -> ModerationMessageRow(
            ModerationMessageKind.ERROR,
            load.message,
            "contractModeration.feePots.error",
        )
        is ModerationLoad.Loaded -> {
            val pots = load.value
            if (pots == null) {
                ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "No answer for this contract.",
                    "contractModeration.feePots.empty",
                )
            } else {
                val controls: @Composable (ContractFeePot) -> Unit = { pot ->
                    FeePotClaimControls(
                        pot = pot,
                        claimants = feePotClaimants(pot, answers),
                        pickedId = picked[pot],
                        onPick = { picked = picked + (pot to it) },
                        label = label,
                        canClaim = canClaim,
                        isClaiming = isClaiming(pot),
                        onClaim = { onClaim(pot, it) },
                    )
                }
                FeePotRow("Owner Pot", pots.owner, "contractModeration.feePots.owner")
                controls(ContractFeePot.OWNER)
                FeePotRow("Moderators Pot", pots.moderators, "contractModeration.feePots.moderators")
                answers?.answers?.firstOrNull()?.second?.let {
                    ModerationFieldRow(
                        "Moderators pot team",
                        it.moderatorsPotTeam.title,
                        modifier = Modifier.testTag("contractModeration.feePots.moderatorsTeam"),
                    )
                }
                controls(ContractFeePot.MODERATORS)
            }
        }
    }
}

/**
 * The claim of [pot]: nothing when no loaded wallet's identity may claim it, a picker when several
 * may. [pickedId] is the picked [FeePotClaimant.id]; one that may not claim falls back to the first.
 */
@Composable
@Suppress("LongParameterList")
internal fun FeePotClaimControls(
    pot: ContractFeePot,
    claimants: List<FeePotClaimant>,
    pickedId: String?,
    onPick: (String) -> Unit,
    label: (String) -> String,
    canClaim: Boolean,
    isClaiming: Boolean,
    onClaim: (FeePotClaimant) -> Unit,
) {
    if (claimants.isEmpty()) return
    val claimant = claimants.firstOrNull { it.id == pickedId } ?: claimants.first()
    if (claimants.size > 1) {
        AccessiblePicker(
            label = "Claim as",
            options = claimants,
            selected = claimant,
            optionLabel = { option ->
                val heldTwice = claimants.count { it.identityId == option.identityId } > 1
                label(option.identityId) + if (heldTwice) " (wallet ${option.walletIdHex.take(8)})" else ""
            },
            testTag = "contractModeration.feePots.claimant.${pot.jsonName}",
            enabled = canClaim,
            optionTestTag = { "contractModeration.feePots.claimant.${pot.jsonName}.${it.id}" },
        ) { onPick(it.id) }
    }
    SubmitButton(
        text = if (claimants.size == 1) {
            "Claim ${pot.title} as ${truncateMiddle(label(claimant.identityId), 10, 6)}"
        } else {
            "Claim ${pot.title}"
        },
        isLoading = isClaiming,
        enabled = canClaim,
        modifier = Modifier.fillMaxWidth().testTag("contractModeration.feePots.claim.${pot.jsonName}"),
    ) { onClaim(claimant) }
    // A contract with fee shares: the claim pays the claimant's own holding,
    // and Rust says how much that is now.
    claimant.feeShareOwed?.let {
        ModerationFieldRow(
            "The claimant's holding is owed (credits)",
            "$it",
            modifier = Modifier.testTag("contractModeration.feePots.feeShareOwed"),
        )
    }
}

/** A claim as its proof showed it: the pot it left and the balances it paid. */
@Composable
private fun FeeClaimResult(claimed: ClaimedContractFees, label: (String) -> String) {
    Column(
        verticalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {}
            .testTag("contractModeration.feePots.claimResult"),
    ) {
        // A shared owner pot: the proof shows the state, and the payout below
        // says what the wait established about a payment.
        Text(
            if (claimed.sharedOwnerPot == null) "${claimed.pot.title} claimed" else "Claim proved",
            style = MaterialTheme.typography.titleSmall,
        )
        ModerationFieldRow("Left in the pot (credits)", "${claimed.potAfterClaim.credits}")
        claimed.potAfterClaim.lastClaimEpoch?.let { ModerationFieldRow("Last claim epoch", "$it") }
        claimed.potAfterClaim.lastClaimantId?.let {
            ModerationFieldRow("Last claimant", label(it), monospaced = true)
        }
        claimed.balances.forEach {
            ModerationFieldRow("Balance of ${label(it.identityId)}", "${it.balance}", monospaced = true)
        }
        claimed.sharedOwnerPot?.let { shared ->
            ModerationFieldRow("Payout", shared.payout.title)
            ModerationFieldRow("Claimant's shares", shared.holding?.shares?.toString() ?: "no holding")
            ModerationFieldRow("Owed now (credits)", "${shared.owed}")
        }
    }
}

/** One pot: its balance and, once it was claimed, the last explicit claim. */
@Composable
private fun FeePotRow(title: String, pot: ContractFeePotState, testTag: String) {
    Column(
        verticalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 4.dp)
            .semantics(mergeDescendants = true) {}
            .testTag(testTag),
    ) {
        Text(title, style = MaterialTheme.typography.titleSmall)
        ModerationFieldRow("Balance (credits)", pot.credits.toString())
        val epoch = pot.lastClaimEpoch
        if (epoch != null) {
            ModerationFieldRow("Last claim epoch", epoch.toString())
            pot.lastClaimTimeMs?.let { ModerationFieldRow("Last claim time", moderationDate(it)) }
            pot.lastClaimantId?.let { ModerationFieldRow("Last claimant", it, monospaced = true) }
        } else {
            Text(
                "Never claimed",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * One moderation list of a contract, a page at a time, in identity id order. "Load More"
 * passes the cursor the last page returned; a page without one was the last. Port of
 * `ContractModerationEntriesView.swift`; the Reload button stands in for its pull to refresh.
 */
@Composable
internal fun ContractModerationEntriesContent(
    sdk: Sdk,
    contractId: String,
    list: ContractModerationList,
    isCurrent: () -> Boolean,
    onModerate: ((identityId: String) -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    val loader = remember(list) { ModerationPagedLoader<ContractModerationEntry, String>() }
    val reload: suspend () -> Unit = {
        loader.reload(
            { startAfter ->
                sdk.contractModeration.entries(contractId, list, startAfter, MODERATION_PAGE_SIZE)
                    ?.let { ModerationPage(it.entries, it.nextStartAfter) }
            },
            isCurrent,
        )
    }
    LaunchedEffect(list) { reload() }

    loader.errorMessage?.let {
        FormSection {
            ModerationMessageRow(ModerationMessageKind.ERROR, it, "contractModeration.entries.error")
        }
    }
    FormSection(title = list.title) {
        if (loader.items.isEmpty()) {
            if (loader.isLoading) {
                ModerationMessageRow(
                    ModerationMessageKind.LOADING,
                    "Loading entries…",
                    "contractModeration.entries.loading",
                )
            } else if (loader.loadedOnce && loader.errorMessage == null) {
                ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "Nobody is on this list.",
                    "contractModeration.entries.empty",
                )
            }
        }
        loader.items.forEach { entry ->
            ContractModerationEntryRow(entry)
            // Only when Rust named an identity of a loaded wallet a moderator of these lists.
            onModerate?.let { moderate ->
                TextButton(
                    onClick = { moderate(entry.identityId) },
                    modifier = Modifier.testTag("contractModeration.entries.moderate.${entry.identityId}"),
                ) { Text("Moderate…") }
            }
        }
        if (loader.nextCursor != null && loader.items.isNotEmpty()) {
            ModerationLoadMoreButton(loader.isLoading, "contractModeration.entries.loadMore") {
                scope.launch { loader.loadMore() }
            }
        }
        TextButton(
            onClick = { scope.launch { reload() } },
            enabled = !loader.isLoading,
            modifier = Modifier.testTag("contractModeration.entries.reload"),
        ) { Text("Reload") }
    }
}

/**
 * One entry: the identity, why it is on the list, and the end of a suspension or, for a
 * warning list entry, every warning it carries.
 */
@Composable
private fun ContractModerationEntryRow(entry: ContractModerationEntry) {
    val tag = "contractModeration.entries.row.${entry.identityId}"
    Column(
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.padding(vertical = 4.dp),
    ) {
        SelectionContainer {
            Text(
                entry.identityId,
                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                modifier = Modifier.testTag(tag),
            )
        }
        entry.untilMs?.let { ModerationFieldRow("Suspended until", moderationDate(it)) }
        val warnings = entry.warnings
        if (!warnings.isNullOrEmpty()) {
            ModerationWarningsView(warnings, tag)
        } else {
            ModerationReasonView(entry.reason)
        }
    }
}

/**
 * One identity's status on a contract's moderation lists. With no list chosen, rs-sdk reads
 * every list the contract keeps; a list chosen must be one the contract keeps, which the node
 * judges. Port of `ContractModerationStatusView.swift`.
 *
 * The inputs are taken at the tap, and an edit of the identity or the lists, or a newer look
 * up, drops the result shown and whatever a running read brings back.
 */
@Composable
internal fun ContractModerationStatusContent(
    sdk: Sdk,
    contractId: String,
    isCurrent: () -> Boolean,
    onModerate: ((identityId: String) -> Unit)?,
) {
    val scope = rememberCoroutineScope()
    var identityId by rememberSaveable { mutableStateOf("") }
    var chosenLists by remember { mutableStateOf(emptySet<ContractModerationList>()) }
    var load by remember { mutableStateOf<ModerationLoad<ContractModerationStatus?>>(ModerationLoad.Idle) }
    var submittedIdentityId by remember { mutableStateOf<String?>(null) }
    // Bumped on every submission and edit, so the completion of a superseded one is dropped
    var submission by remember { mutableIntStateOf(0) }

    fun clearResult() {
        submission++
        submittedIdentityId = null
        load = ModerationLoad.Idle
    }

    val trimmed = identityId.trim()

    FormSection(title = "Identity") {
        OutlinedTextField(
            value = identityId,
            onValueChange = {
                identityId = it
                clearResult()
            },
            label = { Text("Identity ID (base58)") },
            singleLine = true,
            textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
            modifier = Modifier
                .fillMaxWidth()
                .testTag("contractModeration.status.identityId"),
        )
    }

    FormSection(title = "Lists") {
        ContractModerationList.entries.forEach { list ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(list.title, modifier = Modifier.weight(1f))
                Switch(
                    checked = list in chosenLists,
                    onCheckedChange = { isOn ->
                        chosenLists = if (isOn) chosenLists + list else chosenLists - list
                        clearResult()
                    },
                    modifier = Modifier.testTag("contractModeration.status.list.${list.jsonName}"),
                )
            }
        }
        HubFooter("None chosen reads every list the contract keeps.")
    }

    Button(
        onClick = {
            // The inputs are taken now, at the tap
            submission++
            val token = submission
            val lookUpId = trimmed
            // In the order the lists are offered; none chosen reads every list
            val lists = ContractModerationList.entries.filter { it in chosenLists }.ifEmpty { null }
            submittedIdentityId = lookUpId
            load = ModerationLoad.Loading
            scope.launch {
                val result = try {
                    ModerationLoad.Loaded(sdk.contractModeration.status(contractId, lookUpId, lists))
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    ModerationLoad.Failed(moderationErrorText(e))
                }
                if (token == submission && isCurrent()) load = result
            }
        },
        enabled = trimmed.isNotEmpty() && load !is ModerationLoad.Loading,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("contractModeration.status.lookup"),
    ) { Text("Look Up") }
    onModerate?.let { moderate ->
        TextButton(
            onClick = { moderate(trimmed) },
            enabled = trimmed.isNotEmpty(),
            modifier = Modifier.testTag("contractModeration.status.moderate"),
        ) { Text("Moderate This Identity…") }
    }

    if (load !is ModerationLoad.Idle) {
        FormSection(title = "Status") {
            submittedIdentityId?.let {
                ModerationFieldRow(
                    "Identity",
                    it,
                    monospaced = true,
                    modifier = Modifier.testTag("contractModeration.status.submittedIdentityId"),
                )
            }
            when (val current = load) {
                ModerationLoad.Idle -> Unit
                ModerationLoad.Loading -> ModerationMessageRow(
                    ModerationMessageKind.LOADING,
                    "Reading the lists…",
                    "contractModeration.status.loading",
                )
                is ModerationLoad.Failed -> ModerationMessageRow(
                    ModerationMessageKind.ERROR,
                    current.message,
                    "contractModeration.status.error",
                )
                is ModerationLoad.Loaded -> {
                    val status = current.value
                    if (status == null) {
                        ModerationMessageRow(
                            ModerationMessageKind.EMPTY,
                            "No answer for this identity.",
                            "contractModeration.status.empty",
                        )
                    } else {
                        ContractModerationStatusResult(status)
                    }
                }
            }
        }
    }
}

/** The status read: each list read, and what it says. A list not read is not shown as clear. */
@Composable
internal fun ContractModerationStatusResult(status: ContractModerationStatus) {
    ModerationFieldRow(
        "Lists read",
        status.lists.joinToString(", ") { it.title },
        modifier = Modifier.testTag("contractModeration.status.result"),
    )
    status.banned?.let { banned ->
        Column(
            modifier = Modifier
                .semantics(mergeDescendants = true) {}
                .testTag("contractModeration.status.banned"),
        ) {
            ModerationFieldRow("Banned", if (banned) "Yes" else "No")
            status.banReason?.let { ModerationReasonView(it) }
        }
    }
    if (ContractModerationList.SUSPENSIONS in status.lists) {
        Column(
            modifier = Modifier
                .semantics(mergeDescendants = true) {}
                .testTag("contractModeration.status.suspendedUntil"),
        ) {
            ModerationFieldRow(
                "Suspended until",
                status.suspendedUntilMs?.let(::moderationDate) ?: "Not suspended",
            )
            status.suspensionReason?.let { ModerationReasonView(it) }
        }
    }
    status.warnings?.let { warnings ->
        ModerationFieldRow(
            "Warnings",
            warnings.size.toString(),
            modifier = Modifier.testTag("contractModeration.status.warnings"),
        )
        ModerationWarningsView(warnings, "contractModeration.status")
    }
}

/**
 * How many counted moderation actions each member of an elected contract's seated team
 * signed since the moderators pot was last claimed or settled. Port of
 * `ContractModerationActionCountsView.swift`.
 */
@Composable
internal fun ContractModerationActionCountsContent(sdk: Sdk, contractId: String, isCurrent: () -> Boolean) {
    val scope = rememberCoroutineScope()
    val loader = remember(contractId) { ModerationSingleLoader<ContractModerationActionCounts?>() }
    val reload: suspend () -> Unit = {
        loader.reload({ sdk.contractModeration.actionCounts(contractId) }, isCurrent)
    }
    LaunchedEffect(contractId) { reload() }

    FormSection(title = "Counts Since the Last Claim or Settlement") {
        when (val load = loader.load) {
            ModerationLoad.Idle, ModerationLoad.Loading -> ModerationMessageRow(
                ModerationMessageKind.LOADING,
                "Loading counts…",
                "contractModeration.actionCounts.loading",
            )
            is ModerationLoad.Failed -> ModerationMessageRow(
                ModerationMessageKind.ERROR,
                load.message,
                "contractModeration.actionCounts.error",
            )
            is ModerationLoad.Loaded -> {
                val counts = load.value?.counts.orEmpty()
                if (counts.isEmpty()) {
                    ModerationMessageRow(
                        ModerationMessageKind.EMPTY,
                        "No member acted since the last claim or settlement.",
                        "contractModeration.actionCounts.empty",
                    )
                }
                counts.forEach { count ->
                    ModerationFieldRow(
                        count.identityId,
                        count.count.toString(),
                        monospaced = true,
                        modifier = Modifier
                            .semantics(mergeDescendants = true) {}
                            .testTag("contractModeration.actionCounts.row.${count.identityId}"),
                    )
                }
            }
        }
        HubFooter(
            "Bans, suspensions, warnings and document deletions since the moderators pot was " +
                "last claimed or settled. A settlement (a membership change of the team) resets " +
                "the counts even when it pays nothing out. A member that did not act since has " +
                "no count.",
        )
    }
    TextButton(
        onClick = { scope.launch { reload() } },
        enabled = !loader.isLoading,
        modifier = Modifier.testTag("contractModeration.actionCounts.reload"),
    ) { Text("Reload") }
}
