package org.dashfoundation.example.ui.tokens

import org.dashfoundation.example.ui.credits.votingOnlyRecipientRefusal
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.flowOf
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.tokens.GroupAction
import org.dashfoundation.dashsdk.tokens.TokenConfigChange
import org.dashfoundation.dashsdk.tokens.TokenDistributionType
import org.dashfoundation.dashsdk.tokens.setPriceTiers
import org.dashfoundation.dashsdk.wallet.shieldedTokenMintToPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenPurchaseToPoolFromIdentity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.TokenAction
import org.dashfoundation.example.services.tokens.GroupActionRuleEvaluator
import org.dashfoundation.example.services.tokens.GroupActionRuleEvaluator.BannerState
import org.dashfoundation.example.services.tokens.ProvenBalances
import org.dashfoundation.example.services.tokens.OncePerIdentityClaimStore
import org.dashfoundation.example.services.tokens.TokenActionKind
import org.dashfoundation.example.services.tokens.TokenActionResolver
import org.dashfoundation.example.services.tokens.TokenAmounts
import org.dashfoundation.example.services.tokens.TokenDirectPurchasePricing
import org.dashfoundation.dashsdk.persistence.tokens.TokenDistributionChangeRules
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.RecipientPicker
import org.dashfoundation.example.ui.components.RecipientSelectionSaver
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.toHex
import java.math.BigInteger

/**
 * The token-action forms — thin composables over [TokenActionScaffold],
 * each a port of the matching `TokenActions/Token<Action>ActionView.swift`.
 * Every form declares its sections + builds the `Tokens.<action>` call;
 * the shared submit/progress/error/banner machinery lives in the scaffold.
 */
@Composable
fun TokenActionScreen(route: TokenAction, navController: NavHostController) {
    val context = rememberTokenActionContext(route.tokenIdHex, route.identityIdHex)
    if (context == null) {
        Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            CircularProgressIndicator()
        }
        return
    }
    val viewModel: TokenActionViewModel = viewModel()

    when (TokenActionKind.fromId(route.actionId)) {
        TokenActionKind.TRANSFER -> TransferForm(context, viewModel, navController)
        TokenActionKind.MINT -> MintForm(context, viewModel, navController)
        TokenActionKind.BURN -> BurnForm(context, viewModel, navController)
        TokenActionKind.FREEZE -> FreezeFamilyForm(
            context, viewModel, navController, FreezeVariant.FREEZE,
        )
        TokenActionKind.UNFREEZE -> FreezeFamilyForm(
            context, viewModel, navController, FreezeVariant.UNFREEZE,
        )
        TokenActionKind.DESTROY_FROZEN_FUNDS -> FreezeFamilyForm(
            context, viewModel, navController, FreezeVariant.DESTROY_FROZEN_FUNDS,
        )
        TokenActionKind.PAUSE -> PauseResumeForm(context, viewModel, navController, isPause = true)
        TokenActionKind.RESUME -> PauseResumeForm(context, viewModel, navController, isPause = false)
        TokenActionKind.CLAIM -> ClaimForm(context, viewModel, navController)
        TokenActionKind.DIRECT_PURCHASE -> PurchaseForm(context, viewModel, navController)
        TokenActionKind.SET_DIRECT_PURCHASE_PRICE -> SetPriceForm(context, viewModel, navController)
        TokenActionKind.UPDATE_MAX_SUPPLY -> UpdateMaxSupplyForm(context, viewModel, navController)
        TokenActionKind.SHIELD -> ShieldForm(context, viewModel, navController)
        TokenActionKind.SET_CONVENTIONS -> UpdateConventionsForm(context, viewModel, navController)
        TokenActionKind.UPDATE_TRADE_MODE -> UpdateTradeModeForm(context, viewModel, navController)
        TokenActionKind.UPDATE_NEW_TOKENS_DESTINATION ->
            UpdateMintDestinationForm(context, viewModel, navController)
        TokenActionKind.UPDATE_MINTING_DESTINATION_CHOICE ->
            UpdateMintRecipientChoiceForm(context, viewModel, navController)
        TokenActionKind.UPDATE_MAIN_CONTROL_GROUP ->
            UpdateMainControlGroupForm(context, viewModel, navController)
        TokenActionKind.UPDATE_PERMISSIONS -> UpdatePermissionsForm(context, viewModel, navController)
        // No distribution editor, as on iOS: Platform refuses a change of the
        // perpetual distribution as an unsupported feature, and there is no
        // configuration item for the pre-programmed one.
        TokenActionKind.CHANGE_DISTRIBUTION, null ->
            DeferredActionScreen(route.actionId, navController)
    }
}

// ── Shared bits ────────────────────────────────────────────────────────

/** The identity's stored balance of this token (matched on the token relationship key); null when none is stored. */
@Composable
internal fun rememberStoredBalance(context: TokenActionContext): ULong? {
    val container = LocalAppContainer.current
    val flow = remember(context.token.id, context.identity.identityId) {
        container.database.tokenDao().observeBalancesByIdentity(context.identity.identityId)
    }
    val balances by flow.collectAsStateWithLifecycle(initialValue = emptyList())
    return balances.firstOrNull { it.tokenRef?.contentEquals(context.token.id) == true }?.balance?.value
}

/** The identity's held balance of this token: zero when none is stored. */
@Composable
private fun rememberHeldBalance(context: TokenActionContext): ULong = rememberStoredBalance(context) ?: 0uL

@Composable
internal fun AmountSection(
    value: String,
    onValueChange: (String) -> Unit,
    errorText: String?,
    label: String = "Amount",
    testTag: String = "tokenAction.amountField",
) {
    FormSection(title = label) {
        OutlinedTextField(
            value = value,
            onValueChange = onValueChange,
            label = { Text(label) },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
            isError = errorText != null,
            supportingText = { if (errorText != null) Text(errorText) },
            modifier = Modifier
                .fillMaxWidth()
                .padding(vertical = 8.dp)
                .testTag(testTag),
        )
    }
}

private fun bigOrNull(raw: String?): BigInteger? = raw?.let {
    try {
        BigInteger(it)
    } catch (_: NumberFormatException) {
        null
    }
}

// ── Transfer (← TokenTransferActionView.swift) ─────────────────────────

@Composable
private fun TransferForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    var recipient by rememberSaveable(stateSaver = RecipientSelectionSaver) { mutableStateOf(null) }
    var amountText by rememberSaveable { mutableStateOf("") }
    var note by rememberSaveable { mutableStateOf("") }
    val container = LocalAppContainer.current
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()

    val balance = rememberHeldBalance(context)
    val amountRaw = TokenAmounts.parse(amountText, context.token.decimals)
    val exceedsBalance = amountRaw != null && amountRaw > balance
    val canSubmit = recipient != null && amountRaw != null && amountRaw > 0u && !exceedsBalance
    val networkRaw = context.identity.networkRaw

    TokenActionScaffold(
        title = "Transfer",
        context = context,
        banner = BannerState.None, // transfer is never group-gated
        bannerActionLabel = "transfer",
        submitLabel = "Transfer",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        tokenSummaryRows = {
            LabeledContent("Balance", TokenAmounts.format(balance, context.token.decimals))
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val recipientId = recipient?.identityIdHex?.hexToBytes() ?: return@TokenActionScaffold
            val amount = amountRaw ?: return@TokenActionScaffold
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                // A masternode's voter identity holds only a voting key: tokens sent to it could
                // not be spent, so a picked or pasted one is refused (Swift, after #6145).
                votingOnlyRecipientRefusal(
                    container.database.identityDao().getByIdentityId(recipientId), networkRaw, "tokens",
                )?.let { throw IllegalArgumentException(it) }
                val balances = wallet.tokens.transfer(
                    identityId = context.identity.identityId,
                    tokenContractId = context.token.contractId,
                    tokenPosition = context.token.position,
                    recipientId = recipientId,
                    amount = amount,
                    publicNote = noteOrNull,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
                ProvenBalances.persist(
                    balances, context.token, container.database.tokenDao(), sdk, networkRaw,
                    identityDao = container.database.identityDao(),
                )
            }
        },
    ) {
        FormSection(title = "Recipient") {
            RecipientPicker(
                selection = recipient,
                onSelectionChange = { recipient = it },
                networkRaw = networkRaw,
                excludeIdentityIdHex = context.identity.identityId.let {
                    it.joinToString("") { b -> "%02x".format(b) }
                },
            )
        }
        AmountSection(
            value = amountText,
            onValueChange = { amountText = it },
            errorText = if (exceedsBalance) "Amount exceeds your balance." else null,
        )
        PublicNoteField(note) { note = it }
    }
}

// ── Mint (← TokenMintActionView.swift) ─────────────────────────────────

@Composable
private fun MintForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    var mintToSelf by rememberSaveable { mutableStateOf(true) }
    var recipient by rememberSaveable(stateSaver = RecipientSelectionSaver) { mutableStateOf(null) }
    var amountText by rememberSaveable { mutableStateOf("") }
    var note by rememberSaveable { mutableStateOf("") }
    val container = LocalAppContainer.current
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()

    val banner = GroupActionRuleEvaluator.bannerState(
        token.manualMintingRules, token.mainControlGroupPosition,
    )
    // The shielded pool is a second destination, offered on Rust's answer that
    // the token has one; the choice falls back once it is no longer offered.
    var savedDestination by rememberSaveable { mutableStateOf(MintDestination.IdentityBalance) }
    val pool = rememberPoolAvailability(context.manager, token)
    val poolUnavailable = mintPoolUnavailableNote(pool.state, token.mintingAllowChoosingDestination)
    val destination = if (poolUnavailable == null) savedDestination else MintDestination.IdentityBalance
    val toPool = destination == MintDestination.ShieldedPool
    val amountRaw = TokenAmounts.parse(amountText, token.decimals)
    val maxSupply = bigOrNull(token.maxSupply)
    val exceedsMaxSupply = amountRaw != null && maxSupply != null &&
        BigInteger(amountRaw.toString()) > maxSupply
    val canSubmit = amountRaw != null && amountRaw > 0u && !exceedsMaxSupply &&
        (if (toPool) context.identity.walletId != null else mintToSelf || recipient != null)

    TokenActionScaffold(
        title = "Mint",
        context = context,
        // A mint into the pool is this identity's alone: no group action.
        banner = if (toPool) BannerState.None else banner,
        bannerActionLabel = "mint",
        submitLabel = "Mint",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        // A mint into the pool proves for a while and its answer is this entry's.
        backBlocked = viewModel.isSubmitting,
        tokenSummaryRows = {
            token.maxSupply?.let {
                LabeledContent("Max supply", TokenAmounts.format(it, token.decimals))
            }
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val amount = amountRaw ?: return@TokenActionScaffold
            val noteOrNull = note.toPublicNoteOrNull()
            if (toPool) {
                val manager = context.manager ?: return@TokenActionScaffold
                val walletId = context.identity.walletId ?: return@TokenActionScaffold
                viewModel.submit {
                    val notice = poolDepositNotice(PoolDeposit.MINT) {
                        manager.shieldedTokenMintToPoolFromIdentity(
                            walletId = walletId,
                            identityId = context.identity.identityId,
                            contractId = token.contractId,
                            tokenPosition = token.position,
                            amount = amount,
                            publicNote = noteOrNull,
                            shieldedAccount = POOL_DEPOSIT_ACCOUNT,
                        )
                    }
                    viewModel.showNoticeUntilDismissed(notice)
                }
                return@TokenActionScaffold
            }
            // Destination resolution — TokenMintActionView.swift:221-243:
            // self + choosable → explicit own id; self + not choosable →
            // null (defer to the configured destination); else the picked
            // recipient.
            val issuedTo: ByteArray? = if (mintToSelf) {
                if (token.mintingAllowChoosingDestination) context.identity.identityId else null
            } else {
                recipient?.identityIdHex?.hexToBytes() ?: return@TokenActionScaffold
            }
            val groupAction = banner.toGroupAction()
            viewModel.submit {
                val balances = wallet.tokens.mint(
                    identityId = context.identity.identityId,
                    tokenContractId = token.contractId,
                    tokenPosition = token.position,
                    amount = amount,
                    issuedToIdentityId = issuedTo,
                    publicNote = noteOrNull,
                    groupAction = groupAction,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
                ProvenBalances.persist(
                    balances, token, container.database.tokenDao(),
                    sdk, context.identity.networkRaw,
                    identityDao = container.database.identityDao(),
                )
            }
        },
    ) {
        if (!token.mintingAllowChoosingDestination) {
            FormSection {
                Text(
                    "This token does not allow choosing a mint destination — tokens are " +
                        "issued to the configured recipient.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        MintDestinationSection(
            unavailable = poolUnavailable,
            selected = destination,
            // Switching mid-proof would only relabel a mint under way.
            enabled = !viewModel.isSubmitting,
            namesGroup = banner is BannerState.Propose,
            onSelect = { savedDestination = it },
            onRetry = pool.retry,
        )
        if (!toPool) {
            FormSection(title = "Recipient") {
                androidx.compose.foundation.layout.Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        if (token.mintingAllowChoosingDestination) {
                            "Mint to self"
                        } else {
                            "Use configured destination"
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.weight(1f),
                    )
                    Switch(
                        checked = mintToSelf,
                        onCheckedChange = { mintToSelf = it },
                        enabled = token.mintingAllowChoosingDestination,
                        modifier = Modifier.testTag("tokenAction.mintToSelfToggle"),
                    )
                }
                if (!mintToSelf) {
                    RecipientPicker(
                        selection = recipient,
                        onSelectionChange = { recipient = it },
                        networkRaw = context.identity.networkRaw,
                    )
                }
            }
        }
        AmountSection(
            value = amountText,
            onValueChange = { amountText = it },
            errorText = if (exceedsMaxSupply) {
                "Amount exceeds the configured max supply."
            } else {
                null
            },
        )
        PublicNoteField(note) { note = it }
        if (toPool && viewModel.isSubmitting && viewModel.notice == null) PoolProvingNote()
    }
}

// ── Burn (← TokenBurnActionView.swift) ─────────────────────────────────

@Composable
private fun BurnForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    var amountText by rememberSaveable { mutableStateOf("") }
    var note by rememberSaveable { mutableStateOf("") }
    val container = LocalAppContainer.current
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()

    val banner = GroupActionRuleEvaluator.bannerState(
        token.manualBurningRules, token.mainControlGroupPosition,
    )
    val balance = rememberHeldBalance(context)
    val amountRaw = TokenAmounts.parse(amountText, token.decimals)
    val exceedsBalance = amountRaw != null && amountRaw > balance
    val canSubmit = amountRaw != null && amountRaw > 0u && !exceedsBalance

    TokenActionScaffold(
        title = "Burn",
        context = context,
        banner = banner,
        bannerActionLabel = "burn",
        submitLabel = "Burn",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        tokenSummaryRows = {
            LabeledContent("Balance", TokenAmounts.format(balance, token.decimals))
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val amount = amountRaw ?: return@TokenActionScaffold
            val groupAction = banner.toGroupAction()
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                val balances = wallet.tokens.burn(
                    identityId = context.identity.identityId,
                    tokenContractId = token.contractId,
                    tokenPosition = token.position,
                    amount = amount,
                    publicNote = noteOrNull,
                    groupAction = groupAction,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
                ProvenBalances.persist(
                    balances, token, container.database.tokenDao(),
                    sdk, context.identity.networkRaw,
                    identityDao = container.database.identityDao(),
                )
            }
        },
    ) {
        AmountSection(
            value = amountText,
            onValueChange = { amountText = it },
            errorText = if (exceedsBalance) "Amount exceeds your balance." else null,
        )
        PublicNoteField(note) { note = it }
    }
}

// ── Freeze / Unfreeze / Destroy Frozen Funds ───────────────────────────
// (← TokenFreezeActionView / TokenUnfreezeActionView /
//    TokenDestroyFrozenFundsActionView — identical shape: a target
//    identity, a note, and a group-gatable rule.)

private enum class FreezeVariant(
    val title: String,
    val actionLabel: String,
    val targetLabel: String,
) {
    FREEZE("Freeze", "freeze", "Identity to freeze"),
    UNFREEZE("Unfreeze", "unfreeze", "Identity to unfreeze"),
    DESTROY_FROZEN_FUNDS("Destroy Frozen Funds", "destroy", "Frozen identity"),
}

@Composable
private fun FreezeFamilyForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
    variant: FreezeVariant,
) {
    val token = context.token
    var target by rememberSaveable(stateSaver = RecipientSelectionSaver) { mutableStateOf(null) }
    var note by rememberSaveable { mutableStateOf("") }

    val rulesJson = when (variant) {
        FreezeVariant.FREEZE -> token.freezeRules
        FreezeVariant.UNFREEZE -> token.unfreezeRules
        FreezeVariant.DESTROY_FROZEN_FUNDS -> token.destroyFrozenFundsRules
    }
    val banner = GroupActionRuleEvaluator.bannerState(rulesJson, token.mainControlGroupPosition)

    TokenActionScaffold(
        title = variant.title,
        context = context,
        banner = banner,
        bannerActionLabel = variant.actionLabel,
        submitLabel = variant.title,
        canSubmit = target != null,
        viewModel = viewModel,
        navController = navController,
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val frozenId = target?.identityIdHex?.hexToBytes() ?: return@TokenActionScaffold
            val groupAction = banner.toGroupAction()
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                when (variant) {
                    FreezeVariant.FREEZE -> wallet.tokens.freeze(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        frozenIdentityId = frozenId,
                        publicNote = noteOrNull,
                        groupAction = groupAction,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                    FreezeVariant.UNFREEZE -> wallet.tokens.unfreeze(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        frozenIdentityId = frozenId,
                        publicNote = noteOrNull,
                        groupAction = groupAction,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                    FreezeVariant.DESTROY_FROZEN_FUNDS -> wallet.tokens.destroyFrozenFunds(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        frozenIdentityId = frozenId,
                        publicNote = noteOrNull,
                        groupAction = groupAction,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                }
            }
        },
    ) {
        FormSection(title = variant.targetLabel) {
            RecipientPicker(
                selection = target,
                onSelectionChange = { target = it },
                networkRaw = context.identity.networkRaw,
            )
        }
        PublicNoteField(note) { note = it }
    }
}

// ── Pause / Resume (← TokenPauseActionView / TokenResumeActionView) ────

@Composable
private fun PauseResumeForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
    isPause: Boolean,
) {
    val token = context.token
    val tokenDao = LocalAppContainer.current.database.tokenDao()
    var note by rememberSaveable { mutableStateOf("") }
    val banner = GroupActionRuleEvaluator.bannerState(
        token.emergencyActionRules, token.mainControlGroupPosition,
    )
    val title = if (isPause) "Pause" else "Resume"

    TokenActionScaffold(
        title = title,
        context = context,
        banner = banner,
        bannerActionLabel = if (isPause) "pause" else "resume",
        submitLabel = title,
        canSubmit = true,
        viewModel = viewModel,
        navController = navController,
        tokenSummaryRows = {
            LabeledContent("Currently paused", if (token.isPaused) "Yes" else "No")
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val groupAction = banner.toGroupAction()
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                if (isPause) {
                    wallet.tokens.pause(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        publicNote = noteOrNull,
                        groupAction = groupAction,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                } else {
                    wallet.tokens.resume(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        publicNote = noteOrNull,
                        groupAction = groupAction,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                }
                // A single-signer pause or resume took effect on chain, so
                // record it now (TokenPauseActionView.swift /
                // TokenResumeActionView.swift do the same). A group proposal
                // only takes effect once co-signed: the actions screen reads
                // the status from Platform when it opens.
                if (groupAction == GroupAction.None) {
                    try {
                        tokenDao.updatePaused(token.id, isPause)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // The action is done; the actions screen reconciles
                        // the stored flag from Platform when it next opens.
                    }
                }
            }
        },
    ) {
        FormSection {
            Text(
                if (isPause) {
                    "Pausing halts all token operations until a resume is broadcast."
                } else {
                    "Resuming re-enables token operations after a pause."
                },
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        PublicNoteField(note) { note = it }
    }
}

// ── Claim (← TokenClaimActionView.swift) ───────────────────────────────

@Composable
private fun ClaimForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    val identity = context.identity
    val claimStore = LocalAppContainer.current.oncePerIdentityClaimStore
    // Null until the device-local claim memory has loaded, so the default
    // below is computed once, from the real value.
    val oncePerIdentityClaimed by remember(token.id, identity.identityId) {
        claimStore.observe(identity.networkRaw, token.id, identity.identityId)
    }.collectAsStateWithLifecycle(initialValue = null)
    val claimed = oncePerIdentityClaimed ?: false
    val available =
        TokenActionResolver.claimableDistributions(token, identity, context.contract, claimed)
    // The user's pick once made; until then the first kind this identity is
    // eligible for (`preferredClaimDistribution`). With none, the fallback
    // only keeps the value valid: `canSubmit` stays false.
    var pickedOrdinal by rememberSaveable { mutableStateOf<Int?>(null) }
    val selected = pickedOrdinal?.let { TokenDistributionType.entries[it] }
        ?.takeIf { it in available }
        ?: TokenActionResolver.preferredClaimDistribution(
            token, identity, context.contract, claimed,
        )
        ?: TokenDistributionType.PERPETUAL
    var note by rememberSaveable { mutableStateOf("") }
    val canSubmit = oncePerIdentityClaimed != null && available.contains(selected)

    TokenActionScaffold(
        title = "Claim",
        context = context,
        banner = BannerState.None, // claim is never group-gated
        bannerActionLabel = "claim",
        submitLabel = "Claim",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                val oncePerIdentity = selected == TokenDistributionType.ONCE_PER_IDENTITY
                try {
                    wallet.tokens.claim(
                        identityId = identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        distributionType = selected,
                        publicNote = noteOrNull,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                } catch (e: Exception) {
                    // Rejected as already claimed: remember it so the kind
                    // is not offered to this identity again.
                    if (oncePerIdentity && OncePerIdentityClaimStore.isAlreadyClaimed(e)) {
                        claimStore.markClaimed(identity.networkRaw, token.id, identity.identityId)
                    }
                    throw e
                }
                if (oncePerIdentity) {
                    claimStore.markClaimed(identity.networkRaw, token.id, identity.identityId)
                }
            }
        },
    ) {
        if (available.isEmpty()) {
            FormSection {
                Text(
                    "No distributions available to claim.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        } else {
            FormSection(title = "Distribution type") {
                SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                    available.forEachIndexed { index, dist ->
                        SegmentedButton(
                            selected = selected == dist,
                            onClick = { pickedOrdinal = dist.ordinal },
                            enabled = available.size > 1,
                            shape = SegmentedButtonDefaults.itemShape(
                                index = index, count = available.size,
                            ),
                            modifier = Modifier.testTag("tokenAction.distribution.${dist.name}"),
                        ) {
                            Text(
                                when (dist) {
                                    TokenDistributionType.PERPETUAL -> "Perpetual"
                                    TokenDistributionType.PRE_PROGRAMMED -> "Pre-Programmed"
                                    TokenDistributionType.ONCE_PER_IDENTITY -> "Once per identity"
                                },
                            )
                        }
                    }
                }
            }
        }
        PublicNoteField(note) { note = it }
    }
}

// ── Direct Purchase (← TokenPurchaseActionView.swift) ──────────────────

/** Loading / loaded state of the token's direct-purchase price. */
private sealed interface PurchasePriceState {
    data object Loading : PurchasePriceState
    data class Loaded(val pricing: TokenDirectPurchasePricing?) : PurchasePriceState
}

@Composable
private fun PurchaseForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    var amountText by rememberSaveable { mutableStateOf("") }
    val appState = LocalAppState.current
    val container = LocalAppContainer.current
    val sdk by appState.sdk.collectAsStateWithLifecycle()

    // Where the purchase is paid from. The shielded pool is offered only on
    // Rust's answer that this token can be bought that way; identity credits
    // stay available either way.
    // Saved as the enum value itself (by name), so a restored form cannot
    // pick a different source if the entries are ever reordered.
    var savedFundingSource by rememberSaveable { mutableStateOf(PurchaseFundingSource.IdentityCredits) }
    val manager = context.manager
    val pool = rememberPoolAvailability(manager, token)
    val shieldedAvailability = pool.state
    LaunchedEffect(shieldedAvailability) {
        // A funding choice the answer no longer allows falls back to
        // identity credits; while it is being asked the choice is kept.
        if (shieldedAvailability != ShieldedPurchaseAvailabilityState.Loading &&
            !shieldedAvailability.offersShieldedPayment
        ) {
            savedFundingSource = PurchaseFundingSource.IdentityCredits
        }
    }
    val fundingSource = savedFundingSource
        .takeIf { it == PurchaseFundingSource.IdentityCredits || shieldedAvailability.offersShieldedPayment }
        ?: PurchaseFundingSource.IdentityCredits
    val isShielded = fundingSource == PurchaseFundingSource.ShieldedPool
    val isCreditsToPool = fundingSource == PurchaseFundingSource.IdentityCreditsToPool

    // The shielded purchase spends from account 0 of the identity's wallet.
    // Its spendable credits come from Rust; null while not known.
    val walletId = context.identity.walletId
    val shieldedBalance by remember(walletId?.toHex()) {
        walletId?.let { container.shieldedService.accountBalance(it, SHIELDED_PURCHASE_ACCOUNT) }
            ?: flowOf(null)
    }.collectAsStateWithLifecycle(initialValue = null)
    // Rust's fee for a purchase paid from one or two notes, at the network's
    // protocol version (re-read when that version is published).
    val protocolVersion by appState.platformProtocolVersion.collectAsStateWithLifecycle()
    val shieldedFeeEstimate by produceState<Long?>(initialValue = null, manager, protocolVersion, isShielded) {
        value = if (isShielded && manager != null) {
            runCatching {
                manager.estimateShieldedFee(ShieldedProver.FeeKind.TokenPurchaseFromPool)
            }.getOrNull()
        } else {
            null
        }
    }
    // Fetch the configured direct-purchase price when the form opens
    // (mirrors the live balance/status fetch in
    // TokenActionPermissionsView). The canonical token id — needed by the
    // price query — is derived the same way the permissions screen does
    // (`calculateTokenId`). Stays `Loading` until the SDK connects; on a
    // resolved query with no price set it becomes `Loaded(null)` and Buy
    // stays disabled with a clear reason.
    var priceState by remember { mutableStateOf<PurchasePriceState>(PurchasePriceState.Loading) }
    LaunchedEffect(sdk, token.id.toHex()) {
        priceState = PurchasePriceState.Loading
        val activeSdk = sdk ?: return@LaunchedEffect
        val canonicalId = runCatching {
            activeSdk.tokenQueries.calculateTokenId(Base58.encode(token.contractId), token.position)
        }.getOrNull()
        if (canonicalId == null) {
            priceState = PurchasePriceState.Loaded(null)
            return@LaunchedEffect
        }
        val pricing = runCatching {
            activeSdk.tokenQueries.directPurchasePrices(listOf(canonicalId))
        }.getOrNull()?.let { TokenDirectPurchasePricing.parse(it, canonicalId) }
        priceState = PurchasePriceState.Loaded(pricing)
    }

    val amountRaw = TokenAmounts.parse(amountText, token.decimals)
    val pricing = (priceState as? PurchasePriceState.Loaded)?.pricing
    // `costFor` applies the exact tier rule Drive uses to validate the
    // purchase, so this equals the chain's required price. Null means the
    // amount isn't purchasable (below the minimum or outside u64).
    val expectedTotalCost = amountRaw?.let { pricing?.costFor(it) }
    val canSubmit = amountRaw != null && amountRaw > 0u && expectedTotalCost != null &&
        (!isShielded || canSubmitShieldedPurchase(shieldedAvailability, walletId != null, shieldedBalance)) &&
        // Whether the identity's credits cover price and fee is Rust's call.
        (!isCreditsToPool || walletId != null)

    TokenActionScaffold(
        title = "Direct Purchase",
        context = context,
        banner = BannerState.None, // purchase is never group-gated
        bannerActionLabel = "purchase",
        submitLabel = "Buy",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        submitTestTag = "tokenPurchase.buyButton",
        // The shielded purchase proves for a minute or more, and what it
        // returns (submitted, do not buy again) is shown by this entry's
        // view model: leaving would discard it. Blocked for either funding
        // source, so it does not depend on a choice that can be reset while
        // the purchase runs.
        backBlocked = viewModel.isSubmitting,
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val amount = amountRaw ?: return@TokenActionScaffold
            val totalCost = expectedTotalCost ?: return@TokenActionScaffold
            if (isShielded) {
                // Buy from the wallet's shielded notes at the same agreed
                // total the identity path submits. Rust selects the notes,
                // proves, broadcasts and records the activity.
                val shieldedManager = manager ?: return@TokenActionScaffold
                val buyerWalletId = walletId ?: return@TokenActionScaffold
                viewModel.submit {
                    val outcome = shieldedPurchaseOutcomeMessage {
                        shieldedManager.shieldedTokenPurchaseFromPool(
                            walletId = buyerWalletId,
                            contractId = token.contractId,
                            tokenPosition = token.position,
                            tokenCount = amount,
                            totalAgreedPrice = totalCost,
                            account = SHIELDED_PURCHASE_ACCOUNT,
                        )
                    }
                    // The form closes when the buyer dismisses the message.
                    viewModel.showNoticeUntilDismissed(
                        TokenActionNotice("Shielded purchase", outcome, "tokenPurchase.shieldedOutcome"),
                    )
                }
                return@TokenActionScaffold
            }
            if (isCreditsToPool) {
                // The identity pays the same agreed total in credits; the
                // tokens become a note in the token's shielded pool.
                val poolManager = manager ?: return@TokenActionScaffold
                val buyerWalletId = walletId ?: return@TokenActionScaffold
                viewModel.submit {
                    val notice = poolDepositNotice(PoolDeposit.PURCHASE) {
                        poolManager.shieldedTokenPurchaseToPoolFromIdentity(
                            walletId = buyerWalletId,
                            identityId = context.identity.identityId,
                            contractId = token.contractId,
                            tokenPosition = token.position,
                            tokenCount = amount,
                            totalAgreedPrice = totalCost,
                            shieldedAccount = POOL_DEPOSIT_ACCOUNT,
                        )
                    }
                    viewModel.showNoticeUntilDismissed(notice)
                }
                return@TokenActionScaffold
            }
            val signer = context.signerHandle ?: return@TokenActionScaffold
            viewModel.submit {
                // A purchase spends credits: say what happened before the
                // form closes, as the shielded path does, so the buyer is
                // not left guessing and buying again.
                val notice = identityPurchaseNotice(TokenAmounts.format(amount, token.decimals), totalCost) {
                    wallet.tokens.purchase(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        amount = amount,
                        expectedTotalCost = totalCost,
                        signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                        signerHandle = signer,
                    )
                }
                viewModel.showNoticeUntilDismissed(notice)
            }
        },
    ) {
        PurchaseFundingSection(
            availability = shieldedAvailability,
            selected = fundingSource,
            // Switching mid-proof would only relabel a purchase under way.
            enabled = !viewModel.isSubmitting,
            onSelect = { savedFundingSource = it },
            onRetry = pool.retry,
        )
        AmountSection(
            value = amountText,
            onValueChange = { amountText = it },
            errorText = null,
        )
        FormSection {
            when (val state = priceState) {
                PurchasePriceState.Loading -> Text(
                    "Loading the configured direct-purchase price…",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("tokenAction.purchase.status"),
                )
                is PurchasePriceState.Loaded -> {
                    val loadedPricing = state.pricing
                    when {
                        loadedPricing == null -> Text(
                            "This token has no direct-purchase price configured, so it can't " +
                                "be bought directly.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("tokenAction.purchase.status"),
                        )
                        amountRaw == null || amountRaw == 0uL -> Text(
                            "Enter an amount to see the total cost.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("tokenAction.purchase.status"),
                        )
                        expectedTotalCost == null -> Text(
                            purchaseUnavailableReason(loadedPricing, amountRaw, token.decimals),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("tokenAction.purchase.status"),
                        )
                        else -> LabeledContent(
                            "Total cost",
                            "$expectedTotalCost credits",
                        )
                    }
                }
            }
        }
        if (isCreditsToPool) {
            FormSection(title = "Shielded pool") {
                Text(
                    PURCHASED_TO_POOL_NOTE,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("tokenPurchase.toPoolNote"),
                )
            }
            if (viewModel.isSubmitting && viewModel.notice == null) PoolProvingNote()
        }
        if (isShielded) {
            ShieldedPoolSection(shieldedBalance, shieldedFeeEstimate, expectedTotalCost)
            if (viewModel.isSubmitting && viewModel.notice == null) {
                Text(
                    "Proving and broadcasting. Building the shielded proofs can take a minute or more.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.testTag("tokenPurchase.proving"),
                )
            }
        }
    }

}

/**
 * Run an identity-funded [purchase] and say what happened. Success means
 * the SDK call returned normally, which can follow a node error on an earlier
 * send attempt; the proof may show only the buyer's balance (a
 * token without purchase history), so it is worded as submitted, not as a
 * receipt. An unconfirmed broadcast may still execute: the buyer is told not
 * to submit again until its outcome is known (a balance snapshot cannot
 * settle it), and the form closes, as the shielded path does. Other errors
 * propagate to the form's error dialog.
 */
internal suspend fun identityPurchaseNotice(
    amountText: String,
    totalCost: ULong,
    purchase: suspend () -> Unit,
): TokenActionNotice = try {
    purchase()
    TokenActionNotice(
        title = "Purchase submitted",
        message = "The purchase of $amountText for $totalCost credits from this identity's " +
            "balance was submitted. Do not buy again unless you want more.",
        testTag = "tokenPurchase.outcome",
    )
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    if (!paymentMayHaveGoneThrough(e)) throw e
    TokenActionNotice(
        title = "Purchase may have gone through",
        message = "The purchase of $amountText for $totalCost credits was sent, but its result " +
            "could not be confirmed, and it may still go through. Do not submit it again until " +
            "you know its outcome: an unchanged token balance does not mean it failed.",
        testTag = "tokenPurchase.outcome",
    )
}

/** The shielded account a purchase spends from, as on iOS. */
private const val SHIELDED_PURCHASE_ACCOUNT = 0

/**
 * Why an entered [amount] can't be purchased at [pricing] — an under-minimum
 * hint for a tiered schedule, otherwise a generic "not available at this
 * amount" (covers a total beyond the protocol u64 range).
 */
private fun purchaseUnavailableReason(
    pricing: TokenDirectPurchasePricing,
    amount: ULong,
    decimals: Int,
): String {
    val minimum = pricing.minimumPurchaseAmount
    return if (BigInteger(amount.toString()) < minimum) {
        "The minimum direct purchase for this token is " +
            "${TokenAmounts.format(minimum.toString(), decimals)}."
    } else {
        "This amount can't be purchased at the configured price."
    }
}

// ── Set Price (← TokenSetPriceActionView.swift) ────────────────────────

@Composable
private fun SetPriceForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    var mode by rememberSaveable { mutableStateOf(TokenPricingMode.FLAT) }
    var priceText by rememberSaveable { mutableStateOf("") }
    var tierRows by rememberSaveable(stateSaver = TokenPriceTierInputsSaver) {
        mutableStateOf(listOf(TokenPriceTierInput()))
    }
    var note by rememberSaveable { mutableStateOf("") }

    val pricingRule = TokenDistributionChangeRules
        .parse(token.distributionChangeRules)
        ?.changeDirectPurchasePricingRules
    val banner = GroupActionRuleEvaluator.bannerState(
        pricingRule?.toJson(), token.mainControlGroupPosition,
    )
    // Flat credits-per-token price; 0 disables direct purchase.
    val price = priceText.trim().toULongOrNull()
    val tiers = priceTiers(tierRows)
    // A tiered price on a group-gated token would be a paid proposal nobody
    // could co-sign in this app: the pending proposals query reports it without
    // its tiers. Tiers are only ever sent as a single-signer change.
    val tiersBlockedByGroup = mode == TokenPricingMode.TIERS && banner is BannerState.Propose
    val canSubmit = when (mode) {
        TokenPricingMode.FLAT -> price != null
        TokenPricingMode.TIERS -> tiers != null && !tiersBlockedByGroup
    }

    TokenActionScaffold(
        title = "Set Price",
        context = context,
        banner = if (tiersBlockedByGroup) BannerState.None else banner,
        bannerActionLabel = "price change",
        submitLabel = "Set Price",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val noteOrNull = note.toPublicNoteOrNull()
            if (mode == TokenPricingMode.TIERS) {
                val submittedTiers = tiers?.takeIf { !tiersBlockedByGroup } ?: return@TokenActionScaffold
                viewModel.submit {
                    wallet.tokens.setPriceTiers(
                        identityId = context.identity.identityId,
                        tokenContractId = token.contractId,
                        tokenPosition = token.position,
                        tiers = submittedTiers,
                        publicNote = noteOrNull,
                        signerHandle = signer,
                    )
                }
                return@TokenActionScaffold
            }
            val pricePerToken = price ?: return@TokenActionScaffold
            val groupAction = banner.toGroupAction()
            viewModel.submit {
                wallet.tokens.setPrice(
                    identityId = context.identity.identityId,
                    tokenContractId = token.contractId,
                    tokenPosition = token.position,
                    pricePerToken = pricePerToken,
                    publicNote = noteOrNull,
                    groupAction = groupAction,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
            }
        },
    ) {
        FormSection {
            Text(
                // "Enter 0 to disable" holds only for the flat price: a tier
                // priced 0 is a schedule entry, not a cleared schedule.
                when (mode) {
                    TokenPricingMode.FLAT ->
                        "Set the per-token price for direct purchase. Buyers pay credits at this " +
                            "price; enter 0 to disable direct purchase."
                    TokenPricingMode.TIERS ->
                        "Set the per-token price for direct purchase by purchase size. To disable " +
                            "direct purchase, switch to Flat price and enter 0."
                },
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            SegmentedChoice(
                options = TokenPricingMode.entries,
                selected = mode,
                label = { it.title },
                testTag = "tokenSetPrice.modePicker",
                onSelect = { mode = it },
            )
            if (tiersBlockedByGroup) {
                Text(
                    "This price change requires a group action. A tiered price can't be proposed for this " +
                        "token from this app yet: the proposal is paid for when it is submitted, and other " +
                        "members could not co-sign it here. Use Flat price.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("tokenSetPrice.tiersGroupNotice"),
                )
            }
        }
        when (mode) {
            TokenPricingMode.TIERS -> PriceTiersSection(tierRows) { tierRows = it }
            TokenPricingMode.FLAT -> FormSection(title = "Price per token (credits)") {
                OutlinedTextField(
                    value = priceText,
                    onValueChange = { priceText = it },
                    label = { Text("Credits") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    isError = priceText.isNotBlank() && price == null,
                    supportingText = {
                        if (priceText.isNotBlank() && price == null) {
                            Text("Enter a whole, non-negative number of credits.")
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 8.dp)
                        .testTag("tokenAction.priceField"),
                )
            }
        }
        PublicNoteField(note) { note = it }
    }
}

// ── Update Max Supply (← TokenUpdateMaxSupplyActionView.swift) ─────────

@Composable
private fun UpdateMaxSupplyForm(
    context: TokenActionContext,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
) {
    val token = context.token
    val container = LocalAppContainer.current
    var removeCap by rememberSaveable { mutableStateOf(false) }
    var amountText by rememberSaveable { mutableStateOf("") }
    var note by rememberSaveable { mutableStateOf("") }

    val banner = GroupActionRuleEvaluator.bannerState(
        token.maxSupplyChangeRules, token.mainControlGroupPosition,
    )
    val amountRaw = TokenAmounts.parse(amountText, token.decimals)
    val canSubmit = removeCap || (amountRaw != null && amountRaw > 0u)

    TokenActionScaffold(
        title = "Update Max Supply",
        context = context,
        // The update is paid once sent: stay until its outcome is stored or read.
        backBlocked = viewModel.isSubmitting,
        banner = banner,
        bannerActionLabel = "max-supply change",
        submitLabel = "Update Max Supply",
        canSubmit = canSubmit,
        viewModel = viewModel,
        navController = navController,
        tokenSummaryRows = {
            LabeledContent(
                "Current max supply",
                token.maxSupply?.let { TokenAmounts.format(it, token.decimals) } ?: "Unlimited",
            )
        },
        onSubmit = {
            val wallet = context.wallet ?: return@TokenActionScaffold
            val signer = context.signerHandle ?: return@TokenActionScaffold
            val change = if (removeCap) {
                TokenConfigChange.MaxSupply(null)
            } else {
                TokenConfigChange.MaxSupply(amountRaw ?: return@TokenActionScaffold)
            }
            val groupAction = banner.toGroupAction()
            val noteOrNull = note.toPublicNoteOrNull()
            viewModel.submit {
                val outcome = wallet.tokens.updateConfig(
                    identityId = context.identity.identityId,
                    tokenContractId = token.contractId,
                    tokenPosition = token.position,
                    change = change,
                    publicNote = noteOrNull,
                    groupAction = groupAction,
                    signingKeyId = TokenActionContext.SIGNING_KEY_ID,
                    signerHandle = signer,
                )
                storeConfigUpdateOutcome(
                    outcome, container.database, token.contractId, context.identity.networkRaw,
                )?.let {
                    viewModel.showNoticeUntilDismissed(
                        configNotStoredNotice("Max supply updated", "max supply", it),
                    )
                }
            }
        },
    ) {
        FormSection(title = "New max supply") {
            androidx.compose.foundation.layout.Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "Remove cap",
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.weight(1f),
                )
                Switch(
                    checked = removeCap,
                    onCheckedChange = { removeCap = it },
                    modifier = Modifier.testTag("tokenAction.removeCapToggle"),
                )
            }
            if (!removeCap) {
                OutlinedTextField(
                    value = amountText,
                    onValueChange = { amountText = it },
                    label = { Text("Amount") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 8.dp)
                        .testTag("tokenAction.amountField"),
                )
            }
        }
        PublicNoteField(note) { note = it }
    }
}

// ── Deferred editors (← TokenActionPlaceholderView) ────────────────────

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
private fun DeferredActionScreen(actionId: String, navController: NavHostController) {
    val kind = TokenActionKind.fromId(actionId)
    androidx.compose.material3.Scaffold(
        topBar = {
            androidx.compose.material3.TopAppBar(
                title = { Text(kind?.title ?: actionId) },
                navigationIcon = {
                    androidx.compose.material3.IconButton(
                        onClick = { navController.popBackStack() },
                    ) {
                        androidx.compose.material3.Icon(
                            Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = "Back",
                        )
                    }
                },
            )
        },
    ) { padding ->
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                "This action is deferred to a future release",
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

// ── Helpers ────────────────────────────────────────────────────────────

private fun BannerState.toGroupAction(): GroupAction = when (this) {
    is BannerState.Propose -> GroupAction.Propose(groupPosition)
    BannerState.None -> GroupAction.None
}
