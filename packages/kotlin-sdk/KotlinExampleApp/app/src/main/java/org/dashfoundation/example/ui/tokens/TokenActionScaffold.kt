package org.dashfoundation.example.ui.tokens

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
import androidx.compose.material3.AlertDialog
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.navigation.NavHostController
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.tokens.GroupActionRuleEvaluator
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.mayHaveGoneThroughMessage
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.toHex

/**
 * What a form shows after its action returned: everything the dialog
 * renders, fixed when the action ends, so a configuration change cannot
 * relabel it from form state that is reloading.
 */
data class TokenActionNotice(val title: String, val message: String, val testTag: String)

/**
 * Shared submit state for the 12 token-action forms — the Kotlin
 * counterpart of the `isSubmitting` / `submitError` / `submitGeneration`
 * trio each `TokenXxxActionView.swift` carries. Scoped to the action's
 * back-stack entry, so a pop + repush gets a fresh instance and a
 * late-resolving submit from the old instance can't write into the new
 * one (the role of the Swift generation counter).
 */
class TokenActionViewModel : ViewModel() {

    var isSubmitting by mutableStateOf(false)
        private set

    var error by mutableStateOf<String?>(null)

    /** Flips once on success; the scaffold observes it and pops back. */
    var completed by mutableStateOf(false)
        private set

    /**
     * A message the form shows after its action returned and before it
     * closes ([showNoticeUntilDismissed]). Held here, not in the
     * composition, so it survives a configuration change.
     */
    var notice by mutableStateOf<TokenActionNotice?>(null)
        private set

    private var noticeDismissed: CompletableDeferred<Unit>? = null

    /**
     * Show [notice] and suspend until [dismissNotice]. Called at the end
     * of a [submit] block whose result the user must read before the form
     * pops: the action is over, so no retry is offered while it shows.
     */
    suspend fun showNoticeUntilDismissed(notice: TokenActionNotice) {
        val dismissed = CompletableDeferred<Unit>()
        noticeDismissed = dismissed
        this.notice = notice
        try {
            dismissed.await()
        } finally {
            this.notice = null
        }
    }

    /** The user acknowledged [notice]. */
    fun dismissNotice() {
        noticeDismissed?.complete(Unit)
    }

    /**
     * Set once a submit failed in a way that may have gone through
     * ([paymentMayHaveGoneThrough]): the form offers no second submit.
     */
    var held by mutableStateOf(false)
        private set

    /** Run [block] once; concurrent submits are ignored while in flight. */
    fun submit(block: suspend () -> Unit) {
        if (isSubmitting || completed || held) return
        isSubmitting = true
        viewModelScope.launch {
            try {
                block()
                completed = true
            } catch (e: Exception) {
                if (paymentMayHaveGoneThrough(e)) {
                    held = true
                    error = mayHaveGoneThroughMessage(e)
                } else {
                    error = errorMessageWithCode(e) ?: e.toString()
                }
            } finally {
                isSubmitting = false
            }
        }
    }
}

/**
 * Everything a token action form needs to build its `Tokens.<action>`
 * call — the Android mapping of how the Swift forms resolve their
 * dependencies:
 *
 *  - iOS: `identity.wallet?.walletId` → `walletManager.wallet(for:)`;
 *    Android: `identity.walletId` hex → `manager.wallets` map.
 *  - iOS: a per-submit `KeychainSigner(modelContainer:network:)`;
 *    Android: the manager-owned `KeystoreSigner` via
 *    [PlatformWalletManager.signerHandle].
 *  - Signing key: iOS passes the default `signingKeyId: 0` — the FFI
 *    ignores it and Rust selects the first AUTHENTICATION /
 *    MASTER-or-HIGH ECDSA key (TokenActions.swift:75-79). Android does
 *    the same via [SIGNING_KEY_ID].
 */
data class TokenActionContext(
    val token: TokenEntity,
    val identity: IdentityEntity,
    val contract: DataContractEntity?,
    val manager: PlatformWalletManager?,
    val wallet: ManagedPlatformWallet?,
) {
    val signerHandle: Long? get() = manager?.signerHandle

    companion object {
        /** Rust-side key selection; mirrors the ignored iOS default. */
        const val SIGNING_KEY_ID: Int = 0
    }
}

/**
 * Load the `(token, identity, contract, wallet)` tuple behind a token
 * action route. Null while loading; [TokenActionContext.wallet] stays
 * null when the owning wallet isn't loaded (the forms surface that the
 * same way the Swift views do).
 */
@Composable
fun rememberTokenActionContext(
    tokenIdHex: String,
    identityIdHex: String,
): TokenActionContext? {
    val container = LocalAppContainer.current
    val tokenId = remember(tokenIdHex) { tokenIdHex.hexToBytes() }
    val identityId = remember(identityIdHex) { identityIdHex.hexToBytes() }

    val tokenFlow = remember(tokenIdHex) {
        container.database.tokenDao().observeTokenById(tokenId)
    }
    // Every emission: rows compare equal by id, and a rewritten row (the
    // paused flag) must replace the one the form shows.
    val token by tokenFlow.collectEachAsStateWithLifecycle(initialValue = null)

    val identityFlow = remember(identityIdHex) {
        container.database.identityDao().observeByIdentityId(identityId)
    }
    val identity by identityFlow.collectEachAsStateWithLifecycle(initialValue = null)

    val contractIdHex = token?.contractId?.toHex()
    val contractFlow = remember(contractIdHex) {
        val id = token?.contractId
        if (id == null) null else container.database.dataContractDao().observeById(id)
    }
    val contract by (contractFlow
        ?: remember { kotlinx.coroutines.flow.flowOf<DataContractEntity?>(null) })
        .collectEachAsStateWithLifecycle(initialValue = null)

    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by (manager?.wallets
        ?: remember {
            kotlinx.coroutines.flow.MutableStateFlow(
                emptyMap<String, ManagedPlatformWallet>(),
            )
        })
        .collectAsStateWithLifecycle()

    val currentToken = token ?: return null
    val currentIdentity = identity ?: return null
    val wallet = currentIdentity.walletId?.toHex()?.let { walletsMap[it] }
    return TokenActionContext(
        token = currentToken,
        identity = currentIdentity,
        contract = contract,
        manager = manager,
        wallet = wallet,
    )
}

/**
 * Shared frame for the 12 token-action forms — port of the recurring
 * `Form { Token / [group banner] / …sections… / submit }` shape of
 * the `TokenActions` Swift views: token summary header, group-action banner
 * (from [GroupActionRuleEvaluator]), caller-declared sections, submit
 * button with in-flight spinner, error alert, and pop-on-success.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TokenActionScaffold(
    title: String,
    context: TokenActionContext,
    banner: GroupActionRuleEvaluator.BannerState,
    bannerActionLabel: String,
    submitLabel: String,
    canSubmit: Boolean,
    viewModel: TokenActionViewModel,
    navController: NavHostController,
    onSubmit: () -> Unit,
    tokenSummaryRows: @Composable () -> Unit = {},
    submitTestTag: String = "tokenAction.submitButton",
    backBlocked: Boolean = false,
    failedTitle: String = "$title failed",
    notConfirmedTitle: String = failedTitle,
    content: @Composable () -> Unit,
) {
    // Leaving pops the entry and clears [viewModel] with it, so a form whose
    // result must be read ([TokenActionViewModel.showNoticeUntilDismissed])
    // blocks system Back while it runs; the toolbar Back is disabled for
    // the same reason. Same pattern as `DecisionProposalsScreen`.
    BackHandler(enabled = backBlocked) {}

    LaunchedEffect(viewModel.completed) {
        if (viewModel.completed) navController.popBackStack()
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = {
                    IconButton(
                        onClick = { navController.popBackStack() },
                        enabled = !backBlocked,
                    ) {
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
            FormSection(title = "Token") {
                LabeledContent("Token", context.token.name)
                tokenSummaryRows()
            }

            if (banner is GroupActionRuleEvaluator.BannerState.Propose) {
                GroupActionBanner(banner.groupPosition, bannerActionLabel)
            }

            content()

            SubmitButton(
                text = submitLabel,
                isLoading = viewModel.isSubmitting,
                enabled = canSubmit && context.wallet != null && !viewModel.held,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag(submitTestTag),
                onClick = onSubmit,
            )

            if (context.wallet == null) {
                Text(
                    "The wallet that owns this identity isn't loaded.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.error,
                )
            }
        }
    }

    ErrorAlertDialog(
        message = viewModel.error,
        // Held: the action may have been sent, so it did not simply fail.
        title = if (viewModel.held) notConfirmedTitle else failedTitle,
        onDismiss = { viewModel.error = null },
    )

    TokenActionNoticeDialog(viewModel)
}

/**
 * A result the user must read before the form closes
 * ([TokenActionViewModel.showNoticeUntilDismissed]); dismissing it lets the
 * submit finish and the form pop.
 */
@Composable
internal fun TokenActionNoticeDialog(viewModel: TokenActionViewModel) {
    viewModel.notice?.let { notice ->
        AlertDialog(
            onDismissRequest = { viewModel.dismissNotice() },
            title = { Text(notice.title) },
            text = { Text(notice.message, modifier = Modifier.testTag(notice.testTag)) },
            confirmButton = {
                TextButton(onClick = { viewModel.dismissNotice() }) { Text("OK") }
            },
        )
    }
}

/**
 * "This action requires a group action" banner — port of the section at
 * `TokenMintActionView.swift:61-76`.
 */
@Composable
fun GroupActionBanner(groupPosition: Int, actionLabel: String) {
    FormSection(title = "Group action") {
        Text(
            "This $actionLabel requires a group action.",
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.testTag("tokenAction.groupBanner"),
        )
        LabeledContent("Group position", "$groupPosition")
        Text(
            "Submitting will propose a new group action. Other group members " +
                "must sign before it broadcasts.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** Shared optional public-note field (every action form's last input). */
@Composable
fun PublicNoteField(
    value: String,
    onValueChange: (String) -> Unit,
) {
    FormSection(title = "Public note (optional)") {
        OutlinedTextField(
            value = value,
            onValueChange = onValueChange,
            label = { Text("Note") },
            minLines = 1,
            maxLines = 3,
            modifier = Modifier
                .fillMaxWidth()
                .padding(vertical = 8.dp)
                .testTag("tokenAction.noteField"),
        )
    }
}

/** Trimmed note → null when blank (mirror of the Swift `publicNoteOrNil`). */
fun String.toPublicNoteOrNull(): String? = trim().takeIf { it.isNotEmpty() }
