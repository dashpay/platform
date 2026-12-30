package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.P2pqkhAddressRecord
import org.dashfoundation.dashsdk.wallet.P2pqkhBalance
import org.dashfoundation.dashsdk.wallet.deriveP2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesAwaitingStorage
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesToDerive
import org.dashfoundation.dashsdk.wallet.p2pqkhBalance
import org.dashfoundation.dashsdk.wallet.p2pqkhReceiveAddress
import org.dashfoundation.dashsdk.wallet.refreshP2pqkhAddresses
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.services.P2pqkhSearch
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.credits.rememberManagedWalletFor
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.truncateMiddle

/** One read of the wallet. Each part keeps its own failure, as one can fail alone. */
private class PostQuantumSnapshot(
    val records: Result<List<P2pqkhAddressRecord>>,
    val balance: Result<P2pqkhBalance>,
    val awaitingStorage: Result<Int>,
    val missing: Result<Long>,
    val receiveAddress: Result<String>,
)

private enum class PostQuantumAction { DERIVING, ASKING_PLATFORM }

/**
 * The wallet's own post-quantum (P2PQKH, `dash1q…`) Platform addresses
 * (ADDR-13) — port of `PostQuantumAddressesView.swift`, opened from the
 * wallet's Platform Balance menu.
 *
 * Rust decides which addresses exist, which one to receive at and how many
 * are missing. This screen shows that and passes on three requests: find
 * every address that holds or held credits (ADDR-26: Rust derives what is
 * missing and syncs until nothing is), derive the missing addresses (Rust
 * reads the recovery phrase) and ask Platform what the listed ones hold. It
 * reads the wallet again whenever a sync or a request rewrote a stored row.
 *
 * The search runs on the app container, which also starts one for each
 * wallet it loads: the screen shows how the last one ended and holds no
 * native handle.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PostQuantumAddressesScreen(walletIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val wallet = rememberManagedWalletFor(walletId)
    val storedRows by remember(walletIdHex) {
        container.database.platformP2pqkhAddressDao().observeByWallet(walletId)
    }.collectAsStateWithLifecycle(initialValue = emptyList())

    var snapshot by remember(wallet) { mutableStateOf<PostQuantumSnapshot?>(null) }
    var readEpoch by remember { mutableIntStateOf(0) }
    var running by remember { mutableStateOf<PostQuantumAction?>(null) }
    var actionError by remember { mutableStateOf<String?>(null) }
    var copiedAddress by remember { mutableStateOf<String?>(null) }
    // How the last search for this wallet's addresses ended: plain data the
    // app container keeps, from before this screen opened too.
    val searches by container.p2pqkhDiscoveryCoordinator.searches.collectAsStateWithLifecycle()
    val search = searches[walletIdHex.lowercase()]

    // Read again when a search ends as well: it may have derived addresses.
    LaunchedEffect(wallet, storedRows, readEpoch, search) {
        val w = wallet ?: return@LaunchedEffect
        snapshot = PostQuantumSnapshot(
            records = attempt { w.p2pqkhAddresses() },
            balance = attempt { w.p2pqkhBalance() },
            awaitingStorage = attempt { w.p2pqkhAddressesAwaitingStorage().size },
            missing = attempt { w.p2pqkhAddressesToDerive() },
            receiveAddress = attempt { w.p2pqkhReceiveAddress().bech32m },
        )
    }

    // Run one request and read the wallet again, also after a failure: the
    // wallet may hold what part of the request recorded.
    fun run(action: PostQuantumAction, request: suspend (ManagedPlatformWallet) -> Unit) {
        if (running != null) return
        running = action
        scope.launch {
            try {
                actionError = attempt { request(wallet ?: error(WALLET_NOT_LOADED)) }.failureText()
            } finally {
                running = null
                readEpoch++
            }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Post-Quantum Addresses") },
                navigationIcon = {
                    IconButton(
                        onClick = { navController.popBackStack() },
                        modifier = Modifier.testTag("pqAddresses.done"),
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
                .padding(16.dp)
                .testTag("pqAddresses.list"),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            val read = snapshot
            if (read == null) {
                if (wallet == null) Caption(WALLET_NOT_LOADED) else CircularProgressIndicator()
                return@Column
            }
            val records = read.records.getOrDefault(emptyList())

            FormSection(title = "Receive") {
                read.receiveAddress.onSuccess { address ->
                    SelectionContainer {
                        Text(
                            address,
                            style = MaterialTheme.typography.bodySmall,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.testTag("pqAddresses.receive.address"),
                        )
                    }
                    OutlinedButton(
                        onClick = {
                            copyToClipboard(context, address)
                            copiedAddress = address
                        },
                        modifier = Modifier.testTag("pqAddresses.receive.copy"),
                    ) { Text(if (copiedAddress == address) "Copied!" else "Copy Address") }
                }
                ErrorText(read.receiveAddress.failureText(), "pqAddresses.receive.error")
                Caption(
                    "Platform has these addresses from protocol version 16. Credits cannot arrive at " +
                        "one before that.",
                )
            }

            FormSection(title = "Balance") {
                read.balance.onSuccess {
                    LabeledContent(
                        "Proven balance",
                        formatCredits(it.proven),
                        modifier = Modifier.testTag("pqAddresses.balance.proven"),
                    )
                    LabeledContent(
                        "Addresses not proven yet",
                        it.unprovenAddresses.toString(),
                        modifier = Modifier.testTag("pqAddresses.balance.unproven"),
                    )
                }
                read.awaitingStorage.getOrDefault(0).takeIf { it > 0 }?.let {
                    LabeledContent(
                        "Addresses not saved yet",
                        it.toString(),
                        modifier = Modifier.testTag("pqAddresses.balance.awaitingStorage"),
                    )
                }
                ErrorText(
                    read.records.failureText() ?: read.balance.failureText(),
                    "pqAddresses.list.error",
                )
                OutlinedButton(
                    onClick = {
                        run(PostQuantumAction.ASKING_PLATFORM) { w ->
                            w.refreshP2pqkhAddresses(records.map { it.address })
                        }
                    },
                    enabled = running == null && records.isNotEmpty(),
                    modifier = Modifier.testTag("pqAddresses.refresh"),
                ) {
                    Text(if (running == PostQuantumAction.ASKING_PLATFORM) "Asking…" else "Ask Platform Now")
                }
                Caption(
                    "What the last proofs showed. Asking now tells the answering node that the addresses " +
                        "belong together; the regular sync does not need it.",
                )
            }

            FormSection(title = "Address Search") {
                LabeledContent(
                    "Last search",
                    PostQuantumSearchText.status(search),
                    modifier = Modifier.testTag("pqAddresses.search.status"),
                )
                PostQuantumSearchText.lastSearch(search)?.let {
                    Caption(it, Modifier.testTag("pqAddresses.search.result"))
                }
                // Shown unless Rust said that the wallet shows every credit
                // (`P2pqkhDiscovery.showsEveryCredit`). A search that ended
                // short or failed reads as an error, one still to come or
                // under way as a caption.
                PostQuantumSearchText.missingCreditsWarning(search)?.let { warning ->
                    if (search is P2pqkhSearch.Ended || search is P2pqkhSearch.Failed) {
                        ErrorText(warning, "pqAddresses.search.incomplete")
                    } else {
                        Caption(warning, Modifier.testTag("pqAddresses.search.incomplete"))
                    }
                }
                // No warning: nothing can be missing, as on a network that
                // does not have these addresses yet.
                PostQuantumSearchText.note(search)?.let {
                    Caption(it, Modifier.testTag("pqAddresses.search.note"))
                }
                OutlinedButton(
                    onClick = { container.findPostQuantumAddresses(walletIdHex) },
                    enabled = wallet != null && search != P2pqkhSearch.Running,
                    modifier = Modifier.testTag("pqAddresses.search.button"),
                ) {
                    Text(if (search == P2pqkhSearch.Running) "Searching…" else "Find All Addresses")
                }
                Caption(
                    "Derives the addresses this wallet is missing and asks Platform about them until no " +
                        "further one is used. It runs by itself when the app starts and when a wallet is " +
                        "created or restored, and reads the recovery phrase from the Keystore only when an " +
                        "address is missing.",
                )
            }

            FormSection(title = "Derivation") {
                read.missing.onSuccess {
                    LabeledContent(
                        "Addresses to derive",
                        it.toString(),
                        modifier = Modifier.testTag("pqAddresses.derive.missing"),
                    )
                }
                ErrorText(read.missing.failureText(), "pqAddresses.derive.missingError")
                OutlinedButton(
                    onClick = {
                        run(PostQuantumAction.DERIVING) { w ->
                            val manager = container.walletManagerStore.activeManager.value ?: error(WALLET_NOT_LOADED)
                            w.deriveP2pqkhAddresses(manager.mnemonicResolverHandle)
                        }
                    },
                    enabled = running == null && read.missing.getOrDefault(0L) > 0,
                    modifier = Modifier.testTag("pqAddresses.derive.button"),
                ) {
                    Text(if (running == PostQuantumAction.DERIVING) "Deriving…" else "Derive Missing Addresses")
                }
                ErrorText(actionError, "pqAddresses.action.error")
                Caption("Deriving reads this wallet's recovery phrase from the Keystore.")
            }

            val listTitle = if (read.records.isSuccess) "Addresses (${records.size})" else "Addresses"
            FormSection(title = listTitle) {
                if (read.records.isFailure) {
                    Caption("The addresses could not be read. See the error under Balance.")
                } else if (records.isEmpty()) {
                    Caption(
                        "This wallet holds no post-quantum addresses yet.",
                        Modifier.testTag("pqAddresses.empty"),
                    )
                }
                records.forEach { AddressRow(it) }
            }
        }
    }
}

@Composable
private fun AddressRow(record: P2pqkhAddressRecord) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 4.dp)
            .semantics(mergeDescendants = true) {}
            .testTag("pqAddresses.row.${record.accountIndex}.${record.keyType}.${record.addressIndex}"),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                "Account ${record.accountIndex} · #${record.addressIndex}" + if (record.isUsed) " · Used" else "",
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
            )
            Text(
                record.funds?.let { formatCredits(it.balance) } ?: "Not proven yet",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Text(
            truncateMiddle(record.address.bech32m, 18, 10),
            style = MaterialTheme.typography.bodySmall,
            fontFamily = FontFamily.Monospace,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun Caption(text: String, modifier: Modifier = Modifier) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = modifier,
)

@Composable
private fun ErrorText(text: String?, tag: String) {
    if (text == null) return
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.error,
        modifier = Modifier.testTag(tag),
    )
}

private const val WALLET_NOT_LOADED = "The wallet isn't loaded."

/** [block]'s result, with cancellation passed on. */
private suspend fun <T> attempt(block: suspend () -> T): Result<T> = try {
    Result.success(block())
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    Result.failure(e)
}

private fun Result<*>.failureText(): String? = exceptionOrNull()?.let {
    (it as? DashSdkError)?.userMessage?.takeIf(String::isNotBlank) ?: it.message ?: it.javaClass.simpleName
}
