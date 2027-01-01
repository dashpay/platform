package org.dashfoundation.example.ui.tokens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Button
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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.tokens.TokenHistoryEmergencyAction
import org.dashfoundation.dashsdk.tokens.TokenHistoryEntry
import org.dashfoundation.dashsdk.tokens.TokenHistoryKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryPage
import org.dashfoundation.dashsdk.tokens.TokenHistoryRole
import org.dashfoundation.dashsdk.tokens.Tokens
import org.dashfoundation.dashsdk.tokens.configUpdateHistory
import org.dashfoundation.dashsdk.tokens.emergencyActionHistory
import org.dashfoundation.dashsdk.tokens.history
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.contracts.moderation.ModerationFieldRow
import org.dashfoundation.example.ui.contracts.moderation.ModerationLoadMoreButton
import org.dashfoundation.example.ui.contracts.moderation.ModerationMessageKind
import org.dashfoundation.example.ui.contracts.moderation.ModerationMessageRow
import org.dashfoundation.example.ui.contracts.moderation.ModerationPage
import org.dashfoundation.example.ui.contracts.moderation.ModerationPagedLoader
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * A token's recorded events, one page at a time (TOK-28). Port of
 * `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenHistory/TokenHistoryView.swift`;
 * the accessibility identifiers are reused verbatim as test tags.
 *
 * The Rust wallet decides which reads exist, their order (newest first) and
 * the protocol version they need; this screen picks one read, shows its pages
 * as received and shows a refusal word for word. A token that records nothing
 * reads as an empty page, so the empty state also shows the token's stored
 * history-keeping flag. [identityIdHex] is the identity the token was opened
 * as, if any: its wallet reads, and its id seeds the "by identity" field.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
@Suppress("LongMethod", "CyclomaticComplexMethod")
fun TokenHistoryScreen(
    tokenIdHex: String,
    identityIdHex: String?,
    navController: NavHostController,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()

    val token by remember(tokenIdHex) {
        container.database.tokenDao().observeTokenById(tokenIdHex.hexToBytes())
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val contractIdHex = token?.contractId?.toHex()
    val contract by remember(contractIdHex) {
        token?.let { container.database.dataContractDao().observeById(it.contractId) } ?: flowOf(null)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val networkRaw = contract?.networkRaw
    val identities by remember(networkRaw) {
        networkRaw?.let { container.database.identityDao().observeWalletOwnedByNetwork(it) } ?: flowOf(emptyList())
    }.collectEachAsStateWithLifecycle(initialValue = emptyList())
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallets by remember(manager) { manager?.wallets ?: flowOf(emptyMap<String, ManagedPlatformWallet>()) }
        .collectAsStateWithLifecycle(initialValue = emptyMap())

    val support by produceState<TokenHistoryKindSupport?>(initialValue = null) {
        value = withContext(Dispatchers.IO) { TokenHistoryKindSupport.load() }
    }

    val seed = remember(identityIdHex) { identityIdHex?.let { Base58.encode(it.hexToBytes()) }.orEmpty() }
    var listing by rememberSaveable { mutableStateOf(TokenHistoryListing.BY_DATE) }
    var kind by rememberSaveable { mutableStateOf(TokenHistoryKind.MINT) }
    var role by rememberSaveable { mutableStateOf(TokenHistoryRole.ACTOR) }
    var action by rememberSaveable { mutableStateOf(TokenHistoryEmergencyAction.PAUSE) }
    var pageSize by rememberSaveable { mutableIntStateOf(TokenHistoryUi.DEFAULT_PAGE_SIZE) }
    // The text fields as typed, and as last submitted with Load: only the
    // submitted text is read with, so typing does not query per character.
    var identityText by rememberSaveable { mutableStateOf(seed) }
    var submittedIdentityText by rememberSaveable { mutableStateOf(seed) }
    var changeItemTypeText by rememberSaveable { mutableStateOf("") }
    var submittedChangeItemTypeText by rememberSaveable { mutableStateOf("") }
    // Counts the requests to read again with unchanged inputs (Load, Reload, Try
    // Again). Every read starts in the effect below, so a newer one cancels it
    // also while it still computes the token id.
    var submission by remember { mutableIntStateOf(0) }

    val submitTypedText = {
        submittedIdentityText = identityText
        submittedChangeItemTypeText = changeItemTypeText
    }
    val load: () -> Unit = {
        submitTypedText()
        submission++
    }

    val offeredKinds = TokenHistoryUi.offeredKinds(listing, role, support)
    // The picked kind while the listing offers it, otherwise the first one it does offer.
    val shownKind = kind.takeIf { it in offeredKinds } ?: offeredKinds.firstOrNull() ?: kind
    val draft = TokenHistoryUi.draft(
        listing, shownKind, role, submittedIdentityText, action, submittedChangeItemTypeText, pageSize,
    )
    val needsLoadButton =
        listing == TokenHistoryListing.BY_IDENTITY || shownKind == TokenHistoryKind.CONFIG_UPDATE

    val openedWalletHex = identities.firstOrNull { it.identityId.toHex() == identityIdHex }?.walletId?.toHex()
    val wallet = openedWalletHex?.let { wallets[it] } ?: wallets.values.firstOrNull()

    val loader = remember(tokenIdHex) { ModerationPagedLoader<TokenHistoryEntry, ByteArray>() }
    val reload: suspend () -> Unit = reload@{
        val request = (draft as? TokenHistoryDraft.Ready)?.request
        val currentToken = token
        if (request == null || currentToken == null || networkRaw == null) {
            loader.clear()
            return@reload
        }
        val activeSdk = sdk
        if (activeSdk == null) {
            loader.fail("Not connected to a network.")
            return@reload
        }
        if (activeSdk.network.ffiValue != networkRaw) {
            loader.fail("The network changed. This token is on ${Network.fromFfiValue(networkRaw)}.")
            return@reload
        }
        if (wallet == null) {
            loader.fail("No wallet is loaded. Create or import a wallet to read token history.")
            return@reload
        }
        // `TokenEntity.id` is a Room key, not the token id; the SDK computes the
        // token id from the contract id and the position.
        val tokenId = try {
            val text = activeSdk.tokenQueries.calculateTokenId(
                Base58.encode(currentToken.contractId), currentToken.position,
            )
            text?.let(Base58::decodeIdentifier)
                ?: throw IllegalStateException("The SDK returned a token ID that is not base58 text: $text")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            loader.fail(e.message ?: e.toString())
            return@reload
        }
        loader.reload(
            fetch = { cursor ->
                val page = fetchTokenHistory(request, tokenId, wallet.tokens, cursor)
                ModerationPage(page.entries, page.nextStartAfter)
            },
            connectionIsCurrent = { appState.sdk.value === activeSdk },
        )
    }
    LaunchedEffect(draft, sdk, wallet, contractIdHex, networkRaw, submission) { reload() }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("History") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                actions = {
                    TextButton(
                        onClick = { submission++ },
                        enabled = !loader.isLoading,
                        modifier = Modifier.testTag("tokenHistory.reload"),
                    ) { Text("Reload") }
                },
            )
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier.fillMaxSize().padding(padding).imePadding().testTag("tokenHistory.list"),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            item(key = "query") {
                FormSection(title = "Query") {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        SegmentedChoice(
                            options = TokenHistoryListing.entries,
                            selected = listing,
                            label = { it.title },
                            testTag = "tokenHistory.listing",
                            onSelect = { listing = it },
                        )
                        if (listing == TokenHistoryListing.BY_IDENTITY) {
                            SegmentedChoice(
                                options = TokenHistoryRole.entries,
                                selected = role,
                                label = TokenHistoryUi::roleName,
                                testTag = "tokenHistory.role",
                                onSelect = {
                                    role = it
                                    submitTypedText()
                                },
                            )
                        }
                        AccessiblePicker(
                            label = "Kind",
                            options = offeredKinds,
                            selected = shownKind,
                            optionLabel = TokenHistoryUi::kindName,
                            testTag = "tokenHistory.kind",
                            optionTestTag = { "tokenHistory.kind.${it.value}" },
                        ) {
                            kind = it
                            submitTypedText()
                        }
                        when {
                            listing == TokenHistoryListing.BY_IDENTITY -> {
                                OutlinedTextField(
                                    value = identityText,
                                    onValueChange = { identityText = it },
                                    label = { Text("Identity ID (base58)") },
                                    textStyle = MaterialTheme.typography.bodySmall
                                        .copy(fontFamily = FontFamily.Monospace),
                                    modifier = Modifier.fillMaxWidth().testTag("tokenHistory.identityId"),
                                )
                                if (identities.isNotEmpty()) {
                                    AccessiblePicker(
                                        label = "Local identities",
                                        options = identities,
                                        selected = identities.firstOrNull {
                                            Base58.encode(it.identityId) == identityText.trim()
                                        },
                                        optionLabel = { it?.displayLabel() ?: "Choose one" },
                                        testTag = "tokenHistory.identityId.local",
                                    ) { picked ->
                                        picked?.let { identityText = Base58.encode(it.identityId) }
                                        load()
                                    }
                                }
                            }
                            shownKind == TokenHistoryKind.EMERGENCY_ACTION -> SegmentedChoice(
                                options = TokenHistoryEmergencyAction.entries,
                                selected = action,
                                label = TokenHistoryUi::actionName,
                                testTag = "tokenHistory.emergencyAction",
                                onSelect = { action = it },
                            )
                            shownKind == TokenHistoryKind.CONFIG_UPDATE -> OutlinedTextField(
                                value = changeItemTypeText,
                                onValueChange = { changeItemTypeText = it },
                                label = { Text("Change item type (number)") },
                                singleLine = true,
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                modifier = Modifier.fillMaxWidth().testTag("tokenHistory.changeItemType"),
                            )
                        }
                        if (needsLoadButton) {
                            Button(onClick = load, modifier = Modifier.testTag("tokenHistory.load")) { Text("Load") }
                        }
                        Text("Page size", style = MaterialTheme.typography.bodySmall)
                        SegmentedChoice(
                            options = TokenHistoryUi.pageSizes,
                            selected = pageSize,
                            label = { "$it" },
                            testTag = "tokenHistory.pageSize",
                            onSelect = {
                                pageSize = it
                                submitTypedText()
                            },
                        )
                        Text(
                            "One kind of event per read, newest first, as the wallet returns them. " +
                                "Page size is the number of events asked for per page.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }

            val currentToken = token
            if (draft is TokenHistoryDraft.NeedsInput) {
                item(key = "needsInput") {
                    ModerationMessageRow(ModerationMessageKind.EMPTY, draft.text, "tokenHistory.needsInput")
                }
            } else if (currentToken != null) {
                items(loader.items, key = { it.documentId.toHex() }) { entry ->
                    TokenHistoryRow(entry, currentToken.decimals)
                }
                item(key = "state") {
                    Column(modifier = Modifier.fillMaxWidth()) {
                        val error = loader.errorMessage
                        if (loader.isLoading && loader.items.isEmpty()) {
                            ModerationMessageRow(
                                ModerationMessageKind.LOADING, "Loading history…", "tokenHistory.loading",
                            )
                        }
                        if (error != null) {
                            ModerationMessageRow(ModerationMessageKind.ERROR, error, "tokenHistory.error")
                            // After a failed first page, read it again; after a failed later
                            // page, ask for that page again and keep the rows shown.
                            TextButton(
                                onClick = {
                                    if (loader.items.isEmpty()) submission++ else scope.launch { loader.loadMore() }
                                },
                                modifier = Modifier.testTag("tokenHistory.retry"),
                            ) { Text("Try Again") }
                        } else if (loader.loadedOnce && !loader.isLoading && loader.items.isEmpty()) {
                            ModerationMessageRow(
                                ModerationMessageKind.EMPTY,
                                TokenHistoryUi.emptyText(shownKind),
                                "tokenHistory.empty",
                            )
                            TokenHistoryUi.notKeptText(shownKind, currentToken)?.let {
                                ModerationMessageRow(ModerationMessageKind.EMPTY, it, "tokenHistory.notKept")
                            }
                        }
                        if (loader.nextCursor != null && loader.items.isNotEmpty() && error == null) {
                            ModerationLoadMoreButton(loader.isLoading, "tokenHistory.loadMore") {
                                scope.launch { loader.loadMore() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** The one wallet call [request] names. */
private suspend fun fetchTokenHistory(
    request: TokenHistoryRequest,
    tokenId: ByteArray,
    tokens: Tokens,
    startAfter: ByteArray?,
): TokenHistoryPage = when (val query = request.query) {
    is TokenHistoryQuery.ByDate -> tokens.history(tokenId, query.kind, startAfter, request.limit)
    is TokenHistoryQuery.ByIdentity -> tokens.history(
        tokenId, query.kind, query.role, query.identityIdHex.hexToBytes(), startAfter, request.limit,
    )
    is TokenHistoryQuery.EmergencyAction ->
        tokens.emergencyActionHistory(tokenId, query.action, startAfter, request.limit)
    is TokenHistoryQuery.ConfigUpdate ->
        tokens.configUpdateHistory(tokenId, query.changeItemType, startAfter, request.limit)
}

/**
 * One token history entry: the kind and amount, then every field the wallet
 * returned for it. Port of `TokenHistoryRow.swift`.
 */
@Composable
internal fun TokenHistoryRow(entry: TokenHistoryEntry, decimals: Int) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 4.dp)
            .semantics(mergeDescendants = true) {}
            .testTag(TokenHistoryUi.rowTag(entry)),
    ) {
        Text(TokenHistoryUi.headline(entry, decimals), style = MaterialTheme.typography.titleSmall)
        TokenHistoryUi.fields(entry, decimals).forEach {
            ModerationFieldRow(it.label, it.value, monospaced = it.monospaced)
        }
    }
}

/** A segmented single choice; each option's tag is `<testTag>.<its label>`. */
@Composable
internal fun <T> SegmentedChoice(
    options: List<T>,
    selected: T,
    label: (T) -> String,
    testTag: String,
    enabled: Boolean = true,
    onSelect: (T) -> Unit,
) {
    SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth().testTag(testTag)) {
        options.forEachIndexed { index, option ->
            SegmentedButton(
                selected = option == selected,
                onClick = { onSelect(option) },
                enabled = enabled,
                shape = SegmentedButtonDefaults.itemShape(index = index, count = options.size),
                modifier = Modifier.testTag("$testTag.${label(option)}"),
            ) { Text(label(option)) }
        }
    }
}
