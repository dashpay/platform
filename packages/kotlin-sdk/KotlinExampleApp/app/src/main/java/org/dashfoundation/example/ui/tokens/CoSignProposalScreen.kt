package org.dashfoundation.example.ui.tokens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.tokens.GroupAction
import org.dashfoundation.dashsdk.tokens.Groups
import org.dashfoundation.dashsdk.tokens.TokenConfigUpdateOutcome
import org.dashfoundation.dashsdk.tokens.updateConfig
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.CoSignProposal
import org.dashfoundation.example.services.tokens.GroupActionProposal
import org.dashfoundation.example.services.tokens.GroupActionSigner
import org.dashfoundation.example.services.tokens.ContractGroups
import org.dashfoundation.example.services.tokens.ProvenBalances
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.truncateMiddle

/**
 * Review-and-sign for an existing group-action proposal — port of
 * `CoSignProposalView.swift`. Loads the current signer set
 * (`Groups.actionSigners`) + the contract's group membership, renders
 * the original parameters read-only, and dispatches the matching
 * `Tokens.<action>` with `GroupAction.SignExisting(position, actionId,
 * actionIsProposer)` — the co-signer never edits the payload.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CoSignProposalScreen(route: CoSignProposal, navController: NavHostController) {
    val container = LocalAppContainer.current
    val context = rememberTokenActionContext(route.tokenIdHex, route.identityIdHex)
    val proposal = remember(route.proposalJson) { GroupActionProposal.parse(route.proposalJson) }
    val viewModel: TokenActionViewModel = viewModel()

    var signers by remember { mutableStateOf<List<GroupActionSigner>>(emptyList()) }
    var signerList by remember { mutableStateOf(SignerListState.LOADING) }
    var signersAttempt by remember { mutableIntStateOf(0) }
    var loadError by remember { mutableStateOf<String?>(null) }

    val wallet = context?.wallet

    // Read again after a submission ends without closing the screen: Platform
    // may have recorded the signature although the call failed here.
    LaunchedEffect(wallet, proposal?.actionIdBase58, signersAttempt, viewModel.isSubmitting) {
        if (viewModel.isSubmitting || viewModel.completed) return@LaunchedEffect
        val currentProposal = proposal ?: return@LaunchedEffect
        val currentContext = context ?: return@LaunchedEffect
        if (wallet == null) {
            signerList = SignerListState.FAILED
            loadError = "The wallet that owns this identity isn't loaded."
            return@LaunchedEffect
        }
        val actionId = Base58.decodeIdentifier(currentProposal.actionIdBase58)
        if (actionId == null) {
            signerList = SignerListState.FAILED
            return@LaunchedEffect
        }
        signerList = SignerListState.LOADING
        loadError = null
        try {
            val json = wallet.groups.actionSigners(
                tokenContractId = currentContext.token.contractId,
                groupContractPosition = route.groupPosition,
                status = Groups.Status.ACTIVE,
                actionId = actionId,
            )
            signers = GroupActionSigner.parseList(json)
                ?: throw IllegalStateException("Platform's list of signers could not be read.")
            signerList = if (signers.isEmpty()) SignerListState.NOT_OPEN else SignerListState.LOADED
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            loadError = e.message ?: e.toString()
            signerList = SignerListState.FAILED
        }
    }

    LaunchedEffect(viewModel.completed) {
        if (viewModel.completed) navController.popBackStack()
    }

    // An applied configuration update hands back the contract to store, and its
    // answer is this entry's: stay until the submission ends.
    val backBlocked = proposal?.isConfigUpdate == true && viewModel.isSubmitting
    BackHandler(enabled = backBlocked) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Co-sign Proposal") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !backBlocked) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        if (context == null || proposal == null) {
            Column(modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .padding(24.dp)) {
                if (proposal == null && context != null) {
                    Text(
                        "This proposal couldn't be decoded.",
                        color = MaterialTheme.colorScheme.error,
                    )
                } else {
                    CircularProgressIndicator()
                }
            }
            return@Scaffold
        }

        val identityBase58 = Base58.encode(context.identity.identityId)
        val groups = ContractGroups.from(context.contract)
        val members = groups?.members(route.groupPosition) ?: emptyMap()
        val requiredPower = groups?.requiredPower(route.groupPosition) ?: 0
        val totalPower = signers.sumOf { it.power }
        val isUserMember = members.containsKey(identityBase58)
        val hasUserSigned = signers.any { it.identityIdBase58 == identityBase58 }
        val isUserProposer = proposal.proposerBase58 == identityBase58

        val eligibility = coSignEligibility(proposal, isUserMember, hasUserSigned, isUserProposer, signerList)
        val disabledReason = eligibility.disabledReason ?: if (viewModel.held) {
            "The signature may have been sent. Do not sign again until you know its outcome."
        } else {
            null
        }

        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Proposal") {
                LabeledContent("Type", proposal.displayLabel)
                LabeledContent("Action ID", truncateMiddle(proposal.actionIdBase58, 8, 6))
                LabeledContent("Proposer", truncateMiddle(proposal.proposerBase58, 8, 6))
                LabeledContent("Token position", "${proposal.tokenContractPosition}")
                LabeledContent("Group position", "${route.groupPosition}")
            }

            FormSection(title = "Parameters") {
                ProposalParams(proposal)
            }

            FormSection(title = "Signatures") {
                if (signerList == SignerListState.LOADING) {
                    CircularProgressIndicator(modifier = Modifier.padding(8.dp))
                } else {
                    LabeledContent("Total power", "$totalPower of $requiredPower")
                    LabeledContent(
                        "Threshold",
                        "${signers.size} of ${members.size} members signed",
                    )
                    Text(
                        when {
                            hasUserSigned -> "You have signed this proposal."
                            isUserMember -> "You have not signed yet."
                            else -> "You are not a member of this group."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = when {
                            hasUserSigned -> MaterialTheme.colorScheme.primary
                            isUserMember -> MaterialTheme.colorScheme.tertiary
                            else -> MaterialTheme.colorScheme.onSurfaceVariant
                        },
                        modifier = Modifier.testTag("coSign.signStatus"),
                    )
                    loadError?.let {
                        Text(
                            it,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                }
            }

            if (signers.isNotEmpty()) {
                FormSection(title = "Signers") {
                    signers.forEach { signer ->
                        LabeledContent(
                            truncateMiddle(signer.identityIdBase58, 8, 6),
                            "Power ${signer.power}" +
                                if (signer.identityIdBase58 == proposal.proposerBase58) {
                                    " · Proposer"
                                } else {
                                    ""
                                },
                        )
                    }
                }
            }

            SubmitButton(
                text = eligibility.buttonLabel,
                isLoading = viewModel.isSubmitting,
                enabled = wallet != null && eligibility.canSign && !viewModel.held,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("coSign.submitButton"),
            ) {
                val currentWallet = wallet ?: return@SubmitButton
                val signer = context.signerHandle ?: return@SubmitButton
                val actionId = Base58.decodeIdentifier(proposal.actionIdBase58)
                    ?: return@SubmitButton
                val mode = GroupAction.SignExisting(
                    position = route.groupPosition,
                    actionId = actionId,
                    actionIsProposer = isUserProposer,
                )
                viewModel.submit {
                    proposal.proposedConfigChange?.let { change ->
                        // The change goes back as Rust returned it. Rust says
                        // whether this signature applied it and hands back the
                        // contract it produced, as for the proposer's form.
                        val outcome = currentWallet.tokens.updateConfig(
                            identityId = context.identity.identityId,
                            tokenContractId = context.token.contractId,
                            tokenPosition = proposal.tokenContractPosition,
                            proposedChange = change,
                            publicNote = proposal.paramString("publicNote"),
                            groupPosition = route.groupPosition,
                            actionId = actionId,
                            signerHandle = signer,
                        )
                        val notStored = storeConfigUpdateOutcome(
                            outcome, container.database, context.token.contractId, context.identity.networkRaw,
                        )
                        viewModel.showNoticeUntilDismissed(coSignedConfigNotice(outcome, notStored))
                        return@submit
                    }
                    dispatchCoSign(
                        proposal = proposal,
                        context = context,
                        mode = mode,
                        signerHandle = signer,
                        onBalances = { balances ->
                            // A signature that CLOSES a group mint / burn
                            // returns the proof-verified post-action balance —
                            // persist it so the closing co-signer's row updates
                            // immediately (← persistCoSignedBurnBalances).
                            ProvenBalances.persist(
                                balances, context.token, container.database.tokenDao(),
                                identityDao = container.database.identityDao(),
                            )
                        },
                    )
                }
            }
            disabledReason?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("coSign.disabledReason"),
                )
            }
            if (proposal.isConfigUpdate && signerList == SignerListState.FAILED) {
                TextButton(
                    onClick = { signersAttempt++ },
                    enabled = !viewModel.isSubmitting,
                    modifier = Modifier.testTag("coSign.reloadSigners"),
                ) { Text("Reload signers") }
            }
        }
    }

    ErrorAlertDialog(
        message = viewModel.error,
        title = if (viewModel.held) "Co-sign not confirmed" else "Co-sign failed",
        onDismiss = { viewModel.error = null },
    )
    TokenActionNoticeDialog(viewModel)
}

/**
 * What a co-signed configuration update did: still waiting for signatures, or
 * applied, and then why the stored contract still shows the old configuration
 * when it could not be saved ([notStored]).
 */
internal fun coSignedConfigNotice(outcome: TokenConfigUpdateOutcome, notStored: String?): TokenActionNotice {
    val result = when {
        outcome == TokenConfigUpdateOutcome.Pending -> "The proposal still waits for more signatures."
        notStored != null ->
            "The change is applied, but the updated contract could not be saved on this device ($notStored). " +
                "It keeps showing the old configuration until the contract is downloaded again."
        else -> "The change is applied."
    }
    return TokenActionNotice("Signed", "Your signature was broadcast. $result", "coSign.outcome")
}

/** Read-only parameter rows per proposal type (← `paramsSection`). */
@Composable
private fun ProposalParams(proposal: GroupActionProposal) {
    val note = proposal.paramString("publicNote")
    when (proposal.type) {
        "mint" -> {
            LabeledContent("Amount", proposal.paramString("amount") ?: "?")
            LabeledContent(
                "Recipient",
                truncateMiddle(proposal.paramString("recipient") ?: "?", 8, 6),
            )
        }
        "burn" -> {
            LabeledContent("Amount", proposal.paramString("amount") ?: "?")
            LabeledContent(
                "Burn from",
                truncateMiddle(proposal.paramString("burnFrom") ?: "?", 8, 6),
            )
        }
        "freeze", "unfreeze" -> LabeledContent(
            "Target",
            truncateMiddle(proposal.paramString("target") ?: "?", 8, 6),
        )
        "destroyFrozenFunds" -> {
            LabeledContent(
                "Target",
                truncateMiddle(proposal.paramString("target") ?: "?", 8, 6),
            )
            LabeledContent("Amount", proposal.paramString("amount") ?: "?")
        }
        "pause" -> Text(
            "Halts all token operations.",
            style = MaterialTheme.typography.bodyMedium,
        )
        "resume" -> Text(
            "Resumes all token operations.",
            style = MaterialTheme.typography.bodyMedium,
        )
        "setPrice" -> {
            val price = proposal.paramString("pricePerToken")
            if (price != null) {
                LabeledContent("Price per token", "$price credits")
            } else {
                Text("Disables direct purchase.", style = MaterialTheme.typography.bodyMedium)
            }
        }
        "directPurchase" -> {
            LabeledContent("Amount", proposal.paramString("amount") ?: "?")
            LabeledContent("Total cost", "${proposal.paramString("totalCost") ?: "?"} credits")
        }
        "configUpdate" -> {
            Text(
                proposal.summary,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.testTag("coSign.configUpdate.description"),
            )
            Text(
                "Token amounts are in base units, the token's smallest unit, without its decimal places.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        else -> Text(
            "This proposal type isn't supported by the co-sign UI yet.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    note?.let { LabeledContent("Note", it) }
}

/**
 * Route to the right `Tokens.<action>` from the proposal payload,
 * passing the original parameters straight through — port of
 * `CoSignProposalView.dispatch`.
 */
private suspend fun dispatchCoSign(
    proposal: GroupActionProposal,
    context: TokenActionContext,
    mode: GroupAction,
    signerHandle: Long,
    onBalances: suspend (String?) -> Unit,
) {
    val wallet = context.wallet ?: throw IllegalStateException("Wallet not loaded")
    val identityId = context.identity.identityId
    val contractId = context.token.contractId
    val tokenPosition = proposal.tokenContractPosition
    val note = proposal.paramString("publicNote")

    when (proposal.type) {
        "mint" -> {
            val balances = wallet.tokens.mint(
                identityId = identityId,
                tokenContractId = contractId,
                tokenPosition = tokenPosition,
                amount = proposal.paramAmount()
                    ?: throw IllegalStateException("Proposal amount missing"),
                issuedToIdentityId = proposal.paramString("recipient")
                    ?.let { Base58.decodeIdentifier(it) },
                publicNote = note,
                groupAction = mode,
                signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                signerHandle = signerHandle,
            )
            onBalances(balances)
        }
        "burn" -> {
            // The proposal carries `burnFrom`, but the FFI burns from
            // `identityId` — Platform validates the signature against the
            // original proposal's target (← the Swift comment).
            val balances = wallet.tokens.burn(
                identityId = identityId,
                tokenContractId = contractId,
                tokenPosition = tokenPosition,
                amount = proposal.paramAmount()
                    ?: throw IllegalStateException("Proposal amount missing"),
                publicNote = note,
                groupAction = mode,
                signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                signerHandle = signerHandle,
            )
            onBalances(balances)
        }
        "freeze" -> wallet.tokens.freeze(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            frozenIdentityId = proposal.requiredTarget(),
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        "unfreeze" -> wallet.tokens.unfreeze(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            frozenIdentityId = proposal.requiredTarget(),
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        "destroyFrozenFunds" -> wallet.tokens.destroyFrozenFunds(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            frozenIdentityId = proposal.requiredTarget(),
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        "pause" -> wallet.tokens.pause(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        "resume" -> wallet.tokens.resume(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        "setPrice" -> wallet.tokens.setPrice(
            identityId = identityId,
            tokenContractId = contractId,
            tokenPosition = tokenPosition,
            pricePerToken = proposal.paramAmount("pricePerToken") ?: 0u,
            publicNote = note,
            groupAction = mode,
            signingKeyId = TokenActionContext.SIGNING_KEY_ID,
            signerHandle = signerHandle,
        )
        else -> throw IllegalStateException(
            "Proposal type not supported by co-sign UI.",
        )
    }
}

private fun GroupActionProposal.requiredTarget(): ByteArray =
    paramString("target")?.let { Base58.decodeIdentifier(it) }
        ?: throw IllegalStateException("Proposal target missing")
