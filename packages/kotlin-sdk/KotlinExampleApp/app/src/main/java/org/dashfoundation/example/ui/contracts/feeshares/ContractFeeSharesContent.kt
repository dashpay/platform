package org.dashfoundation.example.ui.contracts.feeshares

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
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
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolder
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolding
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHoldingState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOfferState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOpenOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeSharePurchaseState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareTransferState
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimEligibility
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotPayout
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.claimContractFees
import org.dashfoundation.dashsdk.wallet.contractFeeClaimEligibility
import org.dashfoundation.dashsdk.wallet.offerFeeShares
import org.dashfoundation.dashsdk.wallet.purchaseFeeShares
import org.dashfoundation.dashsdk.wallet.transferFeeShares
import org.dashfoundation.dashsdk.wallet.withdrawFeeShareOffer
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.contracts.moderation.HubFooter
import org.dashfoundation.example.ui.contracts.moderation.ModerationFieldRow
import org.dashfoundation.example.ui.contracts.moderation.ModerationLoad
import org.dashfoundation.example.ui.contracts.moderation.ModerationLoadMoreButton
import org.dashfoundation.example.ui.contracts.moderation.ModerationMessageKind
import org.dashfoundation.example.ui.contracts.moderation.ModerationMessageRow
import org.dashfoundation.example.ui.contracts.moderation.ModerationPage
import org.dashfoundation.example.ui.contracts.moderation.ModerationPagedLoader
import org.dashfoundation.example.ui.contracts.moderation.ModerationSingleLoader
import org.dashfoundation.example.ui.contracts.moderation.moderationErrorText
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.mayHaveGoneThroughMessage
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle

/** Rows per page. */
private const val PAGE_SIZE = 20u

/** The form a fee share action opens (← `FeeShareForm`). */
private sealed class FeeShareForm {
    data object Transfer : FeeShareForm()
    data object Offer : FeeShareForm()

    /** Buy from this offer, as it was read. */
    data class Purchase(val offer: ContractFeeShareOpenOffer) : FeeShareForm()
}

/** What a fee share write returned: the state its proof shows (← `FeeShareOutcome`). */
internal sealed class FeeShareOutcome(val title: String) {
    class Claim(val claimed: ClaimedContractFees) : FeeShareOutcome("Claim proved")
    class Transfer(val state: ContractFeeShareTransferState) : FeeShareOutcome("Transfer proved")
    class Offer(val state: ContractFeeShareOfferState) : FeeShareOutcome("Offer proved")
    class Purchase(val state: ContractFeeSharePurchaseState) : FeeShareOutcome("Purchase proved")
}

/**
 * What the Fee Shares screen keeps of a write across a configuration change (a rotation
 * recreates the activity): the request being sent, the identity it is sent as, and the state
 * or the failure it came to.
 * The write runs in [viewModelScope], so it is not cancelled with the composition, and the
 * recreated screen shows "sending" and then the outcome instead of an idle form that invites
 * a second submission. It holds display data only: no native handle, and nothing is sent
 * again by itself.
 */
internal class ContractFeeSharesViewModel : ViewModel() {
    var sending by mutableStateOf<FeeShareRequest?>(null)
        private set

    /**
     * The identity the last request was sent as, base58. The screen's own pick starts over when
     * it is left and opened again, so another identity may be selected while this request is
     * pending or its failure is shown.
     */
    var sentAs by mutableStateOf<String?>(null)
        private set
    var outcome by mutableStateOf<FeeShareOutcome?>(null)
        private set
    var errorText by mutableStateOf<String?>(null)
        private set

    /** Counts the writes that ended, so the screen reads its lists again after each. */
    var writesEnded by mutableIntStateOf(0)
        private set

    /** Sends [request] as [actorId] with [perform], unless a write is still in flight. */
    fun send(request: FeeShareRequest, actorId: String, perform: suspend () -> FeeShareOutcome) {
        if (sending != null) return
        sending = request
        sentAs = actorId
        errorText = null
        outcome = null
        viewModelScope.launch {
            try {
                outcome = perform()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                errorText = feeShareWriteErrorText(e)
            } finally {
                sending = null
                writesEnded++
            }
        }
    }
}

/**
 * The fee shares of one contract (protocol version 16): port of `ContractFeeSharesView.swift`
 * (SwiftExampleApp/Views/ContractFeeShares). Who holds them, the open offers of shares for
 * sale, and, for an identity of a loaded wallet, its holding with what a claim would pay it,
 * and the five actions: claim, transfer, offer, withdraw the offer, and buy from an offer.
 *
 * Everything shown is the SDK's answer. The holders and the offers come a page at a time in
 * the node's order (identity id order; offers are not sorted by price). What a holding is owed
 * is Rust's number (`ManagedPlatformWallet.contractFeeClaimEligibility`), and so is who may
 * claim. The forms pass their numbers on as they are: Rust and Platform say what is allowed,
 * and a refusal is shown with its consensus code.
 *
 * No native handle is held in composition: the wallet is looked up when a call is made.
 */
@Composable
internal fun ContractFeeSharesContent(
    sdk: Sdk,
    contractId: String,
    isCurrent: () -> Boolean,
    writes: ContractFeeSharesViewModel = viewModel(),
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()

    val identities by remember(network.ffiValue) {
        container.database.identityDao().observeWalletOwnedByNetwork(network.ffiValue)
    }.collectEachAsStateWithLifecycle(initialValue = emptyList())
    var actorKey by rememberSaveable { mutableStateOf<String?>(null) }
    val actor = identities.firstOrNull { it.identityId.toHex() == actorKey } ?: identities.firstOrNull()
    val actorId = actor?.let { Base58.encode(it.identityId) }

    val holders = remember(contractId) { ModerationPagedLoader<ContractFeeShareHolder, String>() }
    val offers = remember(contractId) { ModerationPagedLoader<ContractFeeShareOpenOffer, String>() }
    // What is read for the acting identity is kept for that identity alone: another one
    // starts from nothing, so no action of the new identity is offered on the old one's
    // holding, offer or amount owed while the new reads run. A form opened for the identity
    // before is closed with it.
    val holding = remember(contractId, actorId) { ModerationSingleLoader<ContractFeeShareHoldingState?>() }
    val ownOffer = remember(contractId, actorId) { ModerationSingleLoader<ContractFeeShareOpenOffer?>() }
    var eligibility by remember(contractId, actorId) { mutableStateOf<ContractFeeClaimEligibility?>(null) }
    var eligibilityError by remember(contractId, actorId) { mutableStateOf<String?>(null) }
    var form by remember(contractId, actorId) { mutableStateOf<FeeShareForm?>(null) }

    val sending = writes.sending
    val outcome = writes.outcome
    val errorText = writes.errorText

    val label: (String) -> String = { base58 ->
        identities.firstOrNull { Base58.encode(it.identityId) == base58 }
            ?.let { it.alias ?: it.mainDpnsName }
            ?: base58
    }

    val reloadAll: suspend () -> Unit = {
        holders.reload(
            { startAfter ->
                sdk.contractFeeShares.holders(contractId, startAfter, PAGE_SIZE)
                    ?.let { ModerationPage(it.holders, it.nextStartAfter) }
            },
            isCurrent,
        )
        offers.reload(
            { startAfter ->
                sdk.contractFeeShares.offers(contractId, startAfter, PAGE_SIZE)
                    ?.let { ModerationPage(it.offers, it.nextStartAfter) }
            },
            isCurrent,
        )
        val current = actor
        if (current != null && actorId != null) {
            holding.reload({ sdk.contractFeeShares.holding(contractId, actorId) }, isCurrent)
            ownOffer.reload({ sdk.contractFeeShares.offer(contractId, actorId) }, isCurrent)
            // Ask the acting identity's wallet who may claim the owner pot and what each is
            // owed. The state written is this identity's own (it is keyed by it above), and
            // the effect that runs this is cancelled when the identity changes.
            eligibility = null
            eligibilityError = null
            try {
                val contractBytes = Base58.decodeIdentifier(contractId)
                    ?: throw IllegalStateException("The contract id is not a base58 identifier.")
                eligibility = resolveFeeShareWallet(container, current).first
                    .contractFeeClaimEligibility(contractBytes)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                eligibilityError = moderationErrorText(e)
            }
        }
    }
    // Read on entry, for another acting identity, on a press of Reload, and after each write.
    var reloads by remember { mutableIntStateOf(0) }
    LaunchedEffect(contractId, actorId, reloads, writes.writesEnded) { reloadAll() }

    val send: (FeeShareRequest) -> Unit = send@{ request ->
        val current = actor ?: return@send
        form = null
        writes.send(request, Base58.encode(current.identityId)) {
            performFeeShareRequest(container, current, contractId, request)
        }
    }

    FormSection(title = "Identity") {
        if (identities.isEmpty()) {
            ModerationMessageRow(
                ModerationMessageKind.EMPTY,
                "No identity of a loaded wallet on this network. The holders and the offers can still be read.",
                "contractFeeShares.actor.none",
            )
        } else {
            AccessiblePicker(
                label = "Act as",
                options = identities,
                selected = actor ?: identities.first(),
                optionLabel = {
                    it.alias ?: it.mainDpnsName ?: truncateMiddle(Base58.encode(it.identityId), 10, 6)
                },
                testTag = "contractFeeShares.actor",
                enabled = sending == null,
                onSelected = { actorKey = it.identityId.toHex() },
            )
        }
        TextButton(
            onClick = { reloads++ },
            enabled = !holders.isLoading && !offers.isLoading,
            modifier = Modifier.testTag("contractFeeShares.reload"),
        ) { Text("Reload") }
    }

    if (actorId != null) {
        HoldingSection(
            load = holding.load,
            ownOffer = ownOffer.load,
            owed = eligibility?.feeShareOwed?.firstOrNull { it.identityId == actorId }?.owed,
            eligibilityError = eligibilityError,
            enabled = sending == null,
            onClaim = { send(FeeShareRequest.Claim) },
            onTransfer = { form = FeeShareForm.Transfer },
            onOffer = { form = FeeShareForm.Offer },
            onWithdraw = { send(FeeShareRequest.WithdrawOffer) },
        )
    }

    form?.let { open ->
        FeeShareFormSection(
            form = open,
            actorLabel = actorId?.let(label).orEmpty(),
            onCancel = { form = null },
            onSend = send,
        )
    }

    if (sending != null || errorText != null || outcome != null) {
        FormSection(title = "Last Action") {
            writes.sentAs?.let {
                ModerationFieldRow(
                    label = "Sent as",
                    value = label(it),
                    monospaced = true,
                    modifier = Modifier.testTag("contractFeeShares.sentAs"),
                )
            }
            sending?.let {
                ModerationMessageRow(
                    ModerationMessageKind.LOADING,
                    "Sending: ${it.title}…",
                    "contractFeeShares.sending",
                )
            }
            errorText?.let {
                ModerationMessageRow(ModerationMessageKind.ERROR, it, "contractFeeShares.error")
            }
            outcome?.let { FeeShareOutcomeRows(it, label) }
        }
    }

    HoldersSection(holders, label) { scope.launch { holders.loadMore() } }
    OffersSection(
        loader = offers,
        label = label,
        canBuy = actorId != null && sending == null,
        onBuy = { form = FeeShareForm.Purchase(it) },
        onLoadMore = { scope.launch { offers.loadMore() } },
    )
}

/**
 * The wallet [identity]'s fee share calls go through, looked up when the call is made, and
 * the manager whose signer signs. Throws with user-facing copy when it is not loaded.
 */
private fun resolveFeeShareWallet(
    container: AppContainer,
    identity: IdentityEntity,
): Pair<ManagedPlatformWallet, Long> {
    val manager = container.walletManagerStore.activeManager.value
        ?: throw IllegalStateException("Wallet manager not active")
    val walletIdHex = identity.walletId?.toHex()
        ?: throw IllegalStateException("Identity has no wallet linkage")
    val wallet = manager.wallets.value[walletIdHex]
        ?: throw IllegalStateException("Wallet not loaded in the wallet manager")
    return wallet to manager.signerHandle
}

/** One wallet call for [request], its numbers passed on as they are. */
private suspend fun performFeeShareRequest(
    container: AppContainer,
    actor: IdentityEntity,
    contractId: String,
    request: FeeShareRequest,
): FeeShareOutcome {
    val contract = Base58.decodeIdentifier(contractId)
        ?: throw IllegalStateException("The contract id is not a base58 identifier.")
    val (wallet, signer) = resolveFeeShareWallet(container, actor)
    val actorId = actor.identityId
    return when (request) {
        FeeShareRequest.Claim -> FeeShareOutcome.Claim(
            wallet.claimContractFees(actorId, contract, ContractFeePot.OWNER, signer),
        )
        is FeeShareRequest.Transfer -> FeeShareOutcome.Transfer(
            wallet.transferFeeShares(actorId, contract, request.recipientId, request.shares, signer),
        )
        is FeeShareRequest.Offer -> FeeShareOutcome.Offer(
            wallet.offerFeeShares(actorId, contract, request.shares, request.pricePerShare, signer),
        )
        FeeShareRequest.WithdrawOffer -> FeeShareOutcome.Offer(
            wallet.withdrawFeeShareOffer(actorId, contract, signer),
        )
        is FeeShareRequest.Purchase -> FeeShareOutcome.Purchase(
            wallet.purchaseFeeShares(
                actorId, contract, request.sellerId, request.shares, request.totalAgreedPrice, signer,
            ),
        )
    }
}

/**
 * The text a failed fee share write shows, by the class Rust gave the failure: it may have
 * gone through, or the error as it is, each with Platform's consensus code when there is one
 * (← `feeShareWriteErrorText`).
 */
internal fun feeShareWriteErrorText(error: Throwable): String =
    if (paymentMayHaveGoneThrough(error)) {
        // The app's own text for it: do not submit it again until its outcome is known.
        // The holding and the offers read again show their state, not whether this
        // transition executed, so the screen does not point at them as the answer.
        mayHaveGoneThroughMessage(error)
    } else {
        errorMessageWithCode(error) ?: "The request failed."
    }

/**
 * The acting identity's holding, what a claim would pay it, its own offer, and the actions
 * on them.
 *
 * @param owed what Rust says a claim of the identity's holding would pay; null when Rust named
 *   no holding of it. Rust names one only on a contract that declares fee shares, so it also
 *   says whether a claim from this screen is the claim of a holding: the owner pot of any
 *   other contract is paid out whole, which is the Fee Pots section's claim.
 */
@Composable
private fun HoldingSection(
    load: ModerationLoad<ContractFeeShareHoldingState?>,
    ownOffer: ModerationLoad<ContractFeeShareOpenOffer?>,
    owed: ULong?,
    eligibilityError: String?,
    enabled: Boolean,
    onClaim: () -> Unit,
    onTransfer: () -> Unit,
    onOffer: () -> Unit,
    onWithdraw: () -> Unit,
) {
    FormSection(title = "Your Holding") {
        when (load) {
            ModerationLoad.Idle, ModerationLoad.Loading -> ModerationMessageRow(
                ModerationMessageKind.LOADING, "Loading the holding…", "contractFeeShares.holding.loading",
            )
            is ModerationLoad.Failed -> ModerationMessageRow(
                ModerationMessageKind.ERROR, load.message, "contractFeeShares.holding.error",
            )
            is ModerationLoad.Loaded -> {
                val state = load.value
                if (state == null) {
                    ModerationMessageRow(
                        ModerationMessageKind.EMPTY,
                        "No answer for this identity.",
                        "contractFeeShares.holding.empty",
                    )
                } else {
                    val held = state.holding
                    if (state.paidOut == null) {
                        ModerationMessageRow(
                            ModerationMessageKind.EMPTY,
                            "This contract declares no fee shares.",
                            "contractFeeShares.holding.notDeclared",
                        )
                    } else if (held != null) {
                        ModerationFieldRow(
                            "Shares",
                            held.shares.toString(),
                            modifier = Modifier.testTag("contractFeeShares.holding.shares"),
                        )
                        ModerationFieldRow("Unclaimed when last settled (credits)", held.unclaimed.toString())
                    } else {
                        ModerationMessageRow(
                            ModerationMessageKind.EMPTY,
                            "This identity holds no fee shares of this contract.",
                            "contractFeeShares.holding.none",
                        )
                    }
                    ModerationFieldRow(
                        "Owner pot (credits)",
                        state.potCredits.toString(),
                        modifier = Modifier.testTag("contractFeeShares.holding.pot"),
                    )
                }
            }
        }
        owed?.let {
            ModerationFieldRow(
                "Owed now (credits)",
                it.toString(),
                modifier = Modifier.testTag("contractFeeShares.holding.owed"),
            )
        }
        eligibilityError?.let {
            ModerationMessageRow(
                ModerationMessageKind.ERROR,
                "Could not ask what the holding is owed: $it",
                "contractFeeShares.holding.eligibilityError",
            )
        }
        when (ownOffer) {
            is ModerationLoad.Loaded -> ownOffer.value?.let { offer ->
                ModerationFieldRow(
                    "Your offer",
                    "${offer.shares} shares at ${offer.pricePerShare} credits each",
                    modifier = Modifier.testTag("contractFeeShares.ownOffer"),
                )
                TextButton(
                    onClick = onWithdraw,
                    enabled = enabled,
                    modifier = Modifier.testTag("contractFeeShares.withdrawOffer"),
                ) { Text("Withdraw Offer") }
            }
            is ModerationLoad.Failed -> ModerationMessageRow(
                ModerationMessageKind.ERROR, ownOffer.message, "contractFeeShares.ownOffer.error",
            )
            else -> Unit
        }
        if (owed != null) {
            TextButton(
                onClick = onClaim,
                enabled = enabled,
                modifier = Modifier.testTag("contractFeeShares.claim"),
            ) { Text("Claim What the Holding Is Owed") }
        }
        TextButton(
            onClick = onTransfer,
            enabled = enabled,
            modifier = Modifier.testTag("contractFeeShares.transfer"),
        ) { Text("Transfer Shares…") }
        TextButton(
            onClick = onOffer,
            enabled = enabled,
            modifier = Modifier.testTag("contractFeeShares.offer"),
        ) { Text("Offer Shares for Sale…") }
        HubFooter(
            "A claim pays the holding what it is owed and costs a fee: it is worth sending when " +
                "the amount owed is more than that. Shares cannot be moved or offered while the " +
                "contract locks them; Platform refuses that with a fee.",
        )
    }
}

/**
 * Collects the numbers of a transfer, an offer or a purchase and hands the request to the
 * screen, which sends it and shows the result (← `FeeShareFormSheet`). The form only turns
 * text into numbers ([FeeShareAmounts]); whether they are allowed is Rust's and Platform's to
 * say.
 */
@Composable
private fun FeeShareFormSection(
    form: FeeShareForm,
    actorLabel: String,
    onCancel: () -> Unit,
    onSend: (FeeShareRequest) -> Unit,
) {
    var sharesText by remember(form) { mutableStateOf("") }
    var recipientText by remember(form) { mutableStateOf("") }
    var priceText by remember(form) { mutableStateOf("") }
    var totalText by remember(form) { mutableStateOf("") }
    var problem by remember(form) { mutableStateOf<String?>(null) }

    val title = when (form) {
        FeeShareForm.Transfer -> "Transfer Fee Shares"
        FeeShareForm.Offer -> "Offer Fee Shares"
        is FeeShareForm.Purchase -> "Buy Fee Shares"
    }
    FormSection(title = title) {
        ModerationFieldRow(
            "Act as",
            actorLabel,
            monospaced = true,
            modifier = Modifier.testTag("contractFeeShares.form.actor"),
        )
        if (form is FeeShareForm.Purchase) {
            Column(Modifier.testTag("contractFeeShares.form.offer")) {
                ModerationFieldRow("Seller", form.offer.sellerId, monospaced = true)
                ModerationFieldRow("Shares offered", form.offer.shares.toString())
                ModerationFieldRow("Price per share (credits)", form.offer.pricePerShare.toString())
            }
        }
        if (form == FeeShareForm.Transfer) {
            OutlinedTextField(
                value = recipientText,
                onValueChange = { recipientText = it },
                label = { Text("Recipient identity id (base58)") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("contractFeeShares.form.recipient"),
            )
        }
        NumberField(sharesText, { sharesText = it }, "Shares", "contractFeeShares.form.shares")
        when (form) {
            FeeShareForm.Transfer -> HubFooter(
                "The sender keeps what the shares earned until now. Platform refuses, with a fee, " +
                    "more shares than the sender holds or has free, a recipient that is no " +
                    "identity, and a contract that is locked.",
            )
            FeeShareForm.Offer -> {
                NumberField(
                    priceText, { priceText = it }, "Price per share (credits)",
                    "contractFeeShares.form.pricePerShare",
                )
                HubFooter(
                    "This replaces the offer the identity has. The offered shares stay in its " +
                        "holding and keep earning until they are sold.",
                )
            }
            is FeeShareForm.Purchase -> {
                NumberField(
                    totalText, { totalText = it }, "Most you pay for the shares (credits)",
                    "contractFeeShares.form.totalAgreedPrice",
                )
                HubFooter(
                    "The total is your own limit, and the form fills none in: it is the shares " +
                        "times the price you accept for one. Platform charges the seller's price when it " +
                        "comes to less, and refuses the purchase, with a fee, when it comes to " +
                        "more. A limit above the price shown is room for the seller to raise it.",
                )
            }
        }
        problem?.let {
            ModerationMessageRow(ModerationMessageKind.ERROR, it, "contractFeeShares.form.problem")
        }
        SubmitButton(
            text = when (form) {
                FeeShareForm.Transfer -> "Transfer"
                FeeShareForm.Offer -> "Set Offer"
                is FeeShareForm.Purchase -> "Buy"
            },
            isLoading = false,
            modifier = Modifier.fillMaxWidth().testTag("contractFeeShares.form.send"),
        ) {
            val shares = FeeShareAmounts.shares(sharesText)
            if (shares == null) {
                problem = "Shares is not a whole number."
                return@SubmitButton
            }
            val request: FeeShareRequest? = when (form) {
                FeeShareForm.Transfer -> Base58.decodeIdentifier(recipientText)
                    ?.let { FeeShareRequest.Transfer(it, shares) }
                    .also { if (it == null) problem = "The recipient is not a base58 identity id." }
                FeeShareForm.Offer -> FeeShareAmounts.credits(priceText)
                    ?.let { FeeShareRequest.Offer(shares, it) }
                    .also { if (it == null) problem = "The price is not a whole number of credits." }
                is FeeShareForm.Purchase -> {
                    val total = FeeShareAmounts.credits(totalText)
                    val seller = Base58.decodeIdentifier(form.offer.sellerId)
                    when {
                        total == null -> {
                            problem = "The total is not a whole number of credits."
                            null
                        }
                        seller == null -> {
                            problem = "The seller is not a base58 identity id."
                            null
                        }
                        else -> FeeShareRequest.Purchase(seller, shares, total)
                    }
                }
            }
            request?.let(onSend)
        }
        TextButton(onClick = onCancel, modifier = Modifier.testTag("contractFeeShares.form.cancel")) {
            Text("Cancel")
        }
    }
}

@Composable
private fun NumberField(value: String, onChange: (String) -> Unit, label: String, testTag: String) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
        modifier = Modifier.fillMaxWidth().testTag(testTag),
    )
}

/**
 * The state a write's proof shows, field by field (← `FeeShareOutcomeView`). It says so: the
 * state is not evidence that the transition executed.
 */
@Composable
private fun FeeShareOutcomeRows(outcome: FeeShareOutcome, label: (String) -> String) {
    Column(
        verticalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {}
            .testTag("contractFeeShares.result"),
    ) {
        Text(outcome.title, style = MaterialTheme.typography.titleSmall)
        when (outcome) {
            is FeeShareOutcome.Claim -> {
                val claimed = outcome.claimed
                ModerationFieldRow("Owner pot (credits)", claimed.potAfterClaim.credits.toString())
                claimed.balances.forEach {
                    ModerationFieldRow("Balance of ${label(it.identityId)}", it.balance.toString(), monospaced = true)
                }
                val shared = claimed.sharedOwnerPot
                if (shared != null) {
                    ModerationFieldRow("Payout", shared.payout.title)
                    HoldingRows("Claimant ${label(shared.claimantId)}", shared.holding)
                    ModerationFieldRow("Owed now (credits)", shared.owed.toString())
                    ModerationFieldRow("Paid out to holders, ever (credits)", shared.paidOut.toString())
                } else {
                    Text(
                        "The pot was paid out whole: this contract shared no owner pot when the claim was taken.",
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
            is FeeShareOutcome.Transfer -> {
                HoldingRows("Sender ${label(outcome.state.senderId)}", outcome.state.senderHolding)
                OfferRow("Sender's offer", outcome.state.senderOffer)
                HoldingRows("Recipient ${label(outcome.state.recipientId)}", outcome.state.recipientHolding)
            }
            is FeeShareOutcome.Offer ->
                OfferRow("Offer of ${label(outcome.state.sellerId)}", outcome.state.offer)
            is FeeShareOutcome.Purchase -> {
                val state = outcome.state
                HoldingRows("Buyer ${label(state.buyerId)}", state.buyerHolding)
                ModerationFieldRow("Buyer's balance (credits)", state.buyerBalance.toString())
                HoldingRows("Seller ${label(state.sellerId)}", state.sellerHolding)
                OfferRow("Seller's offer", state.sellerOffer)
                state.sellerBalance?.let {
                    ModerationFieldRow("Seller's balance (credits)", it.toString())
                }
            }
        }
        Text(
            "This is the state the proof shows at its block. It is not evidence that the " +
                "transition executed, and it names no amount paid.",
            style = MaterialTheme.typography.labelSmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun HoldingRows(who: String, holding: ContractFeeShareHolding?) {
    if (holding != null) {
        ModerationFieldRow("$who: shares", holding.shares.toString())
        ModerationFieldRow("$who: unclaimed (credits)", holding.unclaimed.toString())
    } else {
        ModerationFieldRow(who, "no holding")
    }
}

@Composable
private fun OfferRow(what: String, offer: ContractFeeShareOffer?) {
    ModerationFieldRow(
        what,
        offer?.let { "${it.shares} shares at ${it.pricePerShare} credits each" } ?: "none",
    )
}

/** What the wait established, in words (← `ContractSharedOwnerPotPayout.title`). */
internal val ContractSharedOwnerPotPayout.title: String
    get() = when (this) {
        ContractSharedOwnerPotPayout.HOLDING -> "The holding was paid"
        ContractSharedOwnerPotPayout.WHOLE_POT_OR_HOLDING -> "The whole pot or the holding (not told apart)"
        ContractSharedOwnerPotPayout.NOT_ESTABLISHED -> "Not established"
    }

/** The holders of the contract's fee shares, a page at a time, in the node's order. */
@Composable
private fun HoldersSection(
    loader: ModerationPagedLoader<ContractFeeShareHolder, String>,
    label: (String) -> String,
    onLoadMore: () -> Unit,
) {
    FormSection(title = "Holders") {
        loader.errorMessage?.let {
            ModerationMessageRow(ModerationMessageKind.ERROR, it, "contractFeeShares.holders.error")
        }
        if (loader.items.isEmpty()) {
            if (loader.isLoading) {
                ModerationMessageRow(
                    ModerationMessageKind.LOADING, "Loading holders…", "contractFeeShares.holders.loading",
                )
            } else if (loader.loadedOnce && loader.errorMessage == null) {
                ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "Nobody holds fee shares of this contract.",
                    "contractFeeShares.holders.empty",
                )
            }
        }
        loader.items.forEach { holder ->
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 4.dp)
                    .semantics(mergeDescendants = true) {}
                    .testTag("contractFeeShares.holders.row.${holder.identityId}"),
            ) {
                ModerationFieldRow("Holder", label(holder.identityId), monospaced = true)
                ModerationFieldRow("Shares", holder.holding.shares.toString())
                ModerationFieldRow("Unclaimed when last settled (credits)", holder.holding.unclaimed.toString())
            }
        }
        if (loader.nextCursor != null && loader.items.isNotEmpty()) {
            ModerationLoadMoreButton(loader.isLoading, "contractFeeShares.holders.loadMore", onLoadMore)
        }
        HubFooter(
            "In identity id order. A holding with no shares left stays listed until its " +
                "unclaimed credits are claimed.",
        )
    }
}

/** The open offers of the contract's fee shares, a page at a time: by seller id, never by price. */
@Composable
private fun OffersSection(
    loader: ModerationPagedLoader<ContractFeeShareOpenOffer, String>,
    label: (String) -> String,
    canBuy: Boolean,
    onBuy: (ContractFeeShareOpenOffer) -> Unit,
    onLoadMore: () -> Unit,
) {
    FormSection(title = "Offers") {
        loader.errorMessage?.let {
            ModerationMessageRow(ModerationMessageKind.ERROR, it, "contractFeeShares.offers.error")
        }
        if (loader.items.isEmpty()) {
            if (loader.isLoading) {
                ModerationMessageRow(
                    ModerationMessageKind.LOADING, "Loading offers…", "contractFeeShares.offers.loading",
                )
            } else if (loader.loadedOnce && loader.errorMessage == null) {
                ModerationMessageRow(
                    ModerationMessageKind.EMPTY,
                    "Nobody offers fee shares of this contract.",
                    "contractFeeShares.offers.empty",
                )
            }
        }
        loader.items.forEach { offer ->
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 4.dp)
                    .semantics(mergeDescendants = true) {}
                    .testTag("contractFeeShares.offers.row.${offer.sellerId}"),
            ) {
                ModerationFieldRow("Seller", label(offer.sellerId), monospaced = true)
                ModerationFieldRow("Shares offered", offer.shares.toString())
                ModerationFieldRow("Price per share (credits)", offer.pricePerShare.toString())
            }
            if (canBuy) {
                TextButton(
                    onClick = { onBuy(offer) },
                    modifier = Modifier.testTag("contractFeeShares.offers.buy.${offer.sellerId}"),
                ) { Text("Buy From This Offer…") }
            }
        }
        if (loader.nextCursor != null && loader.items.isNotEmpty()) {
            ModerationLoadMoreButton(loader.isLoading, "contractFeeShares.offers.loadMore", onLoadMore)
        }
        HubFooter(
            "In seller id order, the only order offers are stored in: the list is not sorted by " +
                "price, so the cheapest offer may be on a later page.",
        )
    }
}
