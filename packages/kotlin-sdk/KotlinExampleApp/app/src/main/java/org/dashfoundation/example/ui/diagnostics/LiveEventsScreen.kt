package org.dashfoundation.example.ui.diagnostics

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.subscriptions.EventSubscription
import org.dashfoundation.dashsdk.subscriptions.SubscriptionEvent
import org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.p2pqkhAddresses
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.util.toHex
import java.security.MessageDigest

/** A running subscription as the Live events screen reads it: an [EventSubscription] in the app. */
interface LiveSubscription {
    val events: Flow<SubscriptionEvent>
    val resumeHeight: StateFlow<ULong?>
    fun cancel()
}

/** What the Live events screen subscribes through: [Sdk.subscribeToEvents] in the app, a fake in tests. */
fun interface LiveEventsSubscriber {
    fun subscribe(filters: List<SubscriptionFilter>, fromBlockHeight: ULong?): LiveSubscription
}

/** [Sdk.subscribeToEvents] with the SDK's default settings. */
fun Sdk.liveEventsSubscriber(): LiveEventsSubscriber = LiveEventsSubscriber { filters, from ->
    subscribeToEvents(filters, from).asLiveSubscription()
}

private fun EventSubscription.asLiveSubscription(): LiveSubscription {
    val subscription = this
    return object : LiveSubscription {
        override val events: Flow<SubscriptionEvent> = subscription.events
        override val resumeHeight: StateFlow<ULong?> = subscription.resumeHeight
        override fun cancel() = subscription.cancel()
    }
}

/** Where the Live events screen keeps each filter's resume height. */
interface ResumeHeightStore {
    suspend fun load(key: String): ULong?
    suspend fun save(key: String, height: ULong)
}

/** [ResumeHeightStore] in the app's DataStore, one entry per filter key. */
class DataStoreResumeHeightStore(private val dataStore: DataStore<Preferences>) : ResumeHeightStore {
    override suspend fun load(key: String): ULong? =
        dataStore.data.map { it[preferenceKey(key)]?.toULongOrNull() }.first()

    override suspend fun save(key: String, height: ULong) {
        dataStore.edit { it[preferenceKey(key)] = height.toString() }
    }

    private fun preferenceKey(key: String) = stringPreferencesKey("liveEvents.resumeHeight.$key")
}

/** The filter the Live events screen subscribes with. */
sealed interface LiveFilterChoice {
    /** The key its resume height is saved under on [networkName]. */
    fun storeKey(networkName: String): String

    fun filters(): List<SubscriptionFilter>

    /** Document transitions on one contract, optionally of one document type. */
    data class Documents(val contractId: String, val documentType: String?) : LiveFilterChoice {
        override fun storeKey(networkName: String) =
            "$networkName.documents.$contractId.${documentType ?: "*"}"

        override fun filters() = listOf(SubscriptionFilter.Documents(contractId, documentType))
    }

    /**
     * Transitions touching the platform addresses of one wallet. A node takes at most
     * [MAX_ADDRESSES_PER_FILTER] addresses in one filter, so a longer list goes into several;
     * a transition that matches any of them is delivered.
     */
    data class WalletAddresses(val walletIdHex: String, val addresses: List<String>) : LiveFilterChoice {
        /** Once per list: the screen asks for the key each time it is drawn. */
        private val listDigest by lazy {
            MessageDigest.getInstance("SHA-256")
                .digest(addresses.sorted().joinToString("\n").encodeToByteArray())
                .copyOf(16).toHex()
        }

        /**
         * Names the very list of addresses, in any order: a height saved for another list says
         * nothing about an address that was not on it.
         */
        override fun storeKey(networkName: String) = "$networkName.addresses.$walletIdHex.$listDigest"

        override fun filters() = addresses.chunked(MAX_ADDRESSES_PER_FILTER).map { SubscriptionFilter.Addresses(it) }
    }

    companion object {
        /** `MAX_ADDRESSES_PER_FILTER` and `MAX_FILTERS` of `dash-platform-queries`, which refuses more. */
        const val MAX_ADDRESSES_PER_FILTER = 256
        const val MAX_FILTERS = 16
    }
}

/**
 * The addresses of a wallet one subscription watches: the post-quantum ones first, since from
 * protocol version 16, which a subscription needs, only they can be credited, then the P2PKH
 * ones, which can still be spent from. Each kind keeps the order given, so the last ones are
 * left out first: [leftOut] do not fit into one subscription.
 */
data class WatchedAddresses(val postQuantum: List<String>, val classical: List<String>, val leftOut: Int) {
    val all: List<String> get() = postQuantum + classical

    /** The counts the screen shows. */
    val summary: String
        get() = "${all.size} (${postQuantum.size} post-quantum, ${classical.size} P2PKH)"

    companion object {
        fun of(
            postQuantum: List<String>,
            classical: List<String>,
            limit: Int = LiveFilterChoice.MAX_ADDRESSES_PER_FILTER * LiveFilterChoice.MAX_FILTERS,
        ): WatchedAddresses {
            val first = postQuantum.take(limit)
            val second = classical.take(limit - first.size)
            return WatchedAddresses(first, second, postQuantum.size + classical.size - first.size - second.size)
        }
    }
}

/** One received event as the list shows it. */
data class LiveEventRow(
    val kind: String,
    val height: ULong?,
    val hashHex: String?,
    val matchedFilters: List<UInt>,
)

internal fun SubscriptionEvent.toRow(): LiveEventRow = when (this) {
    is SubscriptionEvent.StateTransition -> LiveEventRow(
        kind = "State transition",
        height = blockHeight,
        hashHex = stateTransitionHash.toHex(),
        matchedFilters = matchedFilters,
    )
    is SubscriptionEvent.Checkpoint -> LiveEventRow("Checkpoint", blockHeight, null, emptyList())
    SubscriptionEvent.Interrupted -> LiveEventRow("Interrupted", null, null, emptyList())
    SubscriptionEvent.Resumed -> LiveEventRow("Resumed", null, null, emptyList())
}

/**
 * State of the Live events screen. The view model owns the subscription, so no screen holds
 * a native handle: Stop and leaving the screen cancel it, and the SDK destroys the handle as
 * its collection ends. Every rule of the subscription is the Rust SDK's; this keeps the
 * received events, shows the resume height Rust reports and saves it per filter and network,
 * so a later start can resume from it.
 */
class LiveEventsViewModel(private val store: ResumeHeightStore) : ViewModel() {

    sealed interface Status {
        data object Idle : Status
        data object Running : Status

        /** Stopped by the user, or the subscription ended. */
        data object Stopped : Status
        data class Failed(val message: String) : Status
    }

    var status by mutableStateOf<Status>(Status.Idle)
        private set

    /** Newest first, at most [MAX_ROWS]. */
    var rows by mutableStateOf<List<LiveEventRow>>(emptyList())
        private set

    /** The running (or last) subscription's resume height. */
    var resumeHeight by mutableStateOf<ULong?>(null)
        private set

    /** The saved resume height of the filter last shown. */
    var savedHeight by mutableStateOf<ULong?>(null)
        private set

    /** What the running (or last) subscription was started with. */
    var watching by mutableStateOf<LiveFilterChoice?>(null)
        private set

    private var subscription: LiveSubscription? = null
    private var collectJob: Job? = null
    private var shownKey: String? = null

    /** Show the saved resume height of [choice] on [networkName]; null clears it. */
    fun showSaved(choice: LiveFilterChoice?, networkName: String) {
        val key = choice?.storeKey(networkName)
        if (key != shownKey) {
            // The height shown belongs to another filter: it is not this one's to resume from.
            savedHeight = null
        }
        shownKey = key
        if (key == null) return
        viewModelScope.launch {
            val saved = runCatching { store.load(key) }.getOrNull()
            if (shownKey == key) savedHeight = saved
        }
    }

    /**
     * Subscribe with [choice] through [subscriber], from the saved resume height when
     * [fromSaved] and there is one, otherwise live. Does nothing while one runs.
     */
    fun start(
        subscriber: LiveEventsSubscriber,
        choice: LiveFilterChoice,
        networkName: String,
        fromSaved: Boolean,
    ) {
        if (status == Status.Running) return
        val key = choice.storeKey(networkName)
        val from = if (fromSaved) savedHeight else null
        val started = try {
            subscriber.subscribe(choice.filters(), from)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            status = Status.Failed(e.message ?: e.toString())
            return
        }
        subscription = started
        watching = choice
        rows = emptyList()
        resumeHeight = null
        status = Status.Running
        val heights = viewModelScope.launch {
            started.resumeHeight.filterNotNull().collect { height -> keep(key, height) }
        }
        collectJob = viewModelScope.launch {
            try {
                started.events.collect { event -> rows = (listOf(event.toRow()) + rows).take(MAX_ROWS) }
                status = Status.Stopped
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                status = Status.Failed(e.message ?: e.toString())
            } finally {
                heights.cancel()
                // The height read as the collection ended, also after a cancel or an error.
                started.resumeHeight.value?.let { height ->
                    withContext(NonCancellable) { keep(key, height) }
                }
                if (subscription === started) subscription = null
            }
        }
    }

    /** Cancel the running subscription; it ends [Status.Stopped]. */
    fun stop() {
        subscription?.cancel()
    }

    private suspend fun keep(key: String, height: ULong) {
        resumeHeight = height
        if (shownKey == key) savedHeight = height
        try {
            store.save(key, height)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // The screen keeps showing it; the next height saves again.
        }
    }

    override fun onCleared() {
        subscription?.cancel()
    }

    companion object {
        const val MAX_ROWS = 200
    }
}

/** How often and how many times [readUntilComplete] asks again. */
internal const val ADDRESS_READ_INTERVAL_MILLIS = 500L
internal const val ADDRESS_READ_ATTEMPTS = 20

/**
 * [read] the wallet's list (address hash in hex to address) until it has every one of the
 * [stored] hashes, and hand it to [onRead]. The wallet stores a derived address before its own
 * list has it, so a read that a stored row triggered can come too early. [onRead] gets null
 * first, for "not known yet", so an earlier list is not used meanwhile, and a failure when the
 * list stays incomplete.
 */
internal suspend fun readUntilComplete(
    stored: Set<String>,
    read: suspend () -> List<Pair<String, String>>,
    onRead: (Result<List<String>>?) -> Unit,
) {
    onRead(null)
    repeat(ADDRESS_READ_ATTEMPTS) {
        val found = try {
            read()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            onRead(Result.failure(e))
            return
        }
        if (found.mapTo(HashSet()) { it.first }.containsAll(stored)) {
            onRead(Result.success(found.map { it.second }))
            return
        }
        delay(ADDRESS_READ_INTERVAL_MILLIS)
    }
    onRead(Result.failure(IllegalStateException("the wallet does not list every address that is stored for it")))
}

/**
 * What a person must know about the listed addresses before relying on the events.
 * [earlierListSize]: how many addresses the running stream watches, when that is another list.
 */
internal fun walletAddressNotes(
    watched: WatchedAddresses?,
    postQuantumError: String?,
    earlierListSize: Int?,
): List<String> = listOfNotNull(
    when {
        postQuantumError != null -> "The post-quantum addresses could not be read, so nothing can be " +
            "started here: $postQuantumError. Leave this screen and come back to try again."
        watched?.postQuantum?.isEmpty() == true ->
            "The wallet has no post-quantum address, and from protocol version 16 only those can " +
                "receive credits. Derive them under Wallet → Platform Balance → Post-Quantum Addresses."
        else -> null
    },
    watched?.leftOut?.takeIf { it > 0 }?.let {
        "$it more do not fit into one subscription and are not watched."
    },
    earlierListSize?.let {
        "The wallet's addresses changed since the start, and the stream still watches the earlier list of $it."
    },
)

/**
 * Live events: subscribe to committed state transitions (protocol version 16) with one
 * filter, documents on a contract (optionally of one type) or the active wallet's platform
 * addresses, and see the events arrive with the resume height Rust reports. The resume height
 * is saved per filter; "Resume from saved height" starts from it. Mirrors
 * `LiveEventsView.swift`; state and rules: [LiveEventsViewModel].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LiveEventsScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val state: LiveEventsViewModel = viewModel {
        LiveEventsViewModel(DataStoreResumeHeightStore(container.dataStore))
    }

    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()

    var useAddresses by remember { mutableStateOf(false) }
    var contractId by remember { mutableStateOf("") }
    var documentType by remember { mutableStateOf("") }

    // The active wallet, as the app's sync services pick it: the smallest wallet id.
    val noWallets = remember { MutableStateFlow<Map<String, ManagedPlatformWallet>>(emptyMap()) }
    val wallets by (manager?.wallets ?: noWallets).collectAsStateWithLifecycle()
    val activeWallet = wallets.entries.minByOrNull { it.key }?.value
    val classical by remember(activeWallet) {
        activeWallet?.let { wallet ->
            container.database.platformAddressDao().observeByWallet(wallet.walletId)
                .map { rows -> rows.map { it.address }.sorted() }
        } ?: emptyFlow()
    }.collectAsStateWithLifecycle(initialValue = emptyList())
    // The post-quantum ones as Rust writes them, read again when a stored one is added or
    // removed; a balance write changes nothing here. Null until they were read.
    val postQuantum by produceState<Result<List<String>>?>(initialValue = null, activeWallet) {
        value = null
        val wallet = activeWallet ?: return@produceState
        container.database.platformP2pqkhAddressDao().observeByWallet(wallet.walletId)
            .map { rows -> rows.map { it.addressHash.toHex() }.toSet() }
            .distinctUntilChanged()
            .collectLatest { stored ->
                readUntilComplete(
                    stored = stored,
                    read = {
                        // Unused ones first: the one the wallet offers to receive at is unused.
                        wallet.p2pqkhAddresses().sortedBy { it.isUsed }
                            .map { it.address.hash.toHex() to it.address.bech32m }
                    },
                ) { value = it }
            }
    }
    val watched = remember(classical, postQuantum) {
        postQuantum?.let { WatchedAddresses.of(it.getOrDefault(emptyList()), classical) }
    }

    val walletChoice = remember(activeWallet, watched, postQuantum) {
        // Not without the post-quantum ones: such a stream would miss every credit.
        watched?.all?.takeIf { it.isNotEmpty() && postQuantum?.isSuccess == true }
            ?.let { list -> activeWallet?.let { LiveFilterChoice.WalletAddresses(it.walletIdHex, list) } }
    }
    val choice: LiveFilterChoice? = when {
        useAddresses -> walletChoice
        contractId.isNotBlank() -> LiveFilterChoice.Documents(
            contractId.trim(),
            documentType.trim().ifEmpty { null },
        )
        else -> null
    }
    LaunchedEffect(choice?.storeKey(network.networkName)) {
        state.showSaved(choice, network.networkName)
    }
    val running = state.status == LiveEventsViewModel.Status.Running

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Live Events") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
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
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Filter") {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(
                        selected = !useAddresses,
                        onClick = { useAddresses = false },
                        enabled = !running,
                        label = { Text("Documents") },
                        modifier = Modifier.testTag("liveEvents.filter.documents"),
                    )
                    FilterChip(
                        selected = useAddresses,
                        onClick = { useAddresses = true },
                        enabled = !running,
                        label = { Text("Wallet addresses") },
                        modifier = Modifier.testTag("liveEvents.filter.addresses"),
                    )
                }
                if (useAddresses) {
                    LabeledContent(
                        "Wallet",
                        activeWallet?.walletIdHex?.take(12)?.let { "$it…" } ?: "No wallet loaded",
                    )
                    LabeledContent(
                        "Platform addresses",
                        when {
                            activeWallet == null -> "None"
                            watched == null -> "Reading…"
                            else -> watched.summary
                        },
                        modifier = Modifier.testTag("liveEvents.walletAddressesText"),
                    )
                    val notes = walletAddressNotes(
                        watched = watched,
                        postQuantumError = postQuantum?.exceptionOrNull()?.let { it.message ?: it.toString() },
                        // Also when the wallet was removed; not while its addresses are being read.
                        earlierListSize = (state.watching as? LiveFilterChoice.WalletAddresses)?.takeIf {
                            running && (activeWallet == null || postQuantum?.isSuccess == true) &&
                                it.storeKey(network.networkName) != choice?.storeKey(network.networkName)
                        }?.addresses?.size,
                    )
                    if (notes.isNotEmpty()) {
                        Text(
                            notes.joinToString("\n"),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("liveEvents.walletAddressesNote"),
                        )
                    }
                    Text(
                        "Names every listed address to the nodes streamed from, so they learn " +
                            "the addresses belong together. A saved height counts for this very " +
                            "list of addresses only.",
                        style = MaterialTheme.typography.bodySmall,
                    )
                } else {
                    OutlinedTextField(
                        value = contractId,
                        onValueChange = { contractId = it },
                        label = { Text("Data contract id (base58)") },
                        singleLine = true,
                        enabled = !running,
                        modifier = Modifier.fillMaxWidth().testTag("liveEvents.contractIdField"),
                    )
                    OutlinedTextField(
                        value = documentType,
                        onValueChange = { documentType = it },
                        label = { Text("Document type (optional)") },
                        singleLine = true,
                        enabled = !running,
                        modifier = Modifier.fillMaxWidth().testTag("liveEvents.documentTypeField"),
                    )
                }
            }

            FormSection(title = "Subscription") {
                LabeledContent(
                    "Status",
                    when (val s = state.status) {
                        LiveEventsViewModel.Status.Idle -> "Not started"
                        LiveEventsViewModel.Status.Running -> "Running"
                        LiveEventsViewModel.Status.Stopped -> "Stopped"
                        is LiveEventsViewModel.Status.Failed -> "Failed: ${s.message}"
                    },
                    modifier = Modifier.testTag("liveEvents.statusText"),
                )
                LabeledContent(
                    "Resume height",
                    state.resumeHeight?.toString() ?: "None yet",
                    modifier = Modifier.testTag("liveEvents.resumeHeightText"),
                )
                LabeledContent(
                    "Saved height",
                    state.savedHeight?.toString() ?: "None",
                    modifier = Modifier.testTag("liveEvents.savedHeight"),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = {
                            val current = sdk ?: return@Button
                            val picked = choice ?: return@Button
                            state.start(current.liveEventsSubscriber(), picked, network.networkName, fromSaved = false)
                        },
                        enabled = sdk != null && choice != null && !running,
                        modifier = Modifier.testTag("liveEvents.startButton"),
                    ) { Text("Start") }
                    OutlinedButton(
                        onClick = {
                            val current = sdk ?: return@OutlinedButton
                            val picked = choice ?: return@OutlinedButton
                            state.start(current.liveEventsSubscriber(), picked, network.networkName, fromSaved = true)
                        },
                        enabled = sdk != null && choice != null && !running && state.savedHeight != null,
                        modifier = Modifier.testTag("liveEvents.resumeButton"),
                    ) { Text("Resume from saved height") }
                }
                OutlinedButton(
                    onClick = { state.stop() },
                    enabled = running,
                    modifier = Modifier.testTag("liveEvents.stopButton"),
                ) { Text("Stop") }
                Text(
                    "Needs a network at protocol version 16. A checkpoint means every match " +
                        "through its height was delivered; matched filters are the node's word. " +
                        "Events can repeat after a reconnect or a resume.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            FormSection(title = "Events (${state.rows.size})") {
                if (state.rows.isEmpty()) {
                    Text(
                        "No events yet",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                state.rows.forEachIndexed { index, row ->
                    Column(modifier = Modifier.fillMaxWidth().testTag("liveEvents.row.$index")) {
                        LabeledContent(row.kind, row.height?.let { "Height $it" } ?: "")
                        row.hashHex?.let { hash ->
                            Text(
                                hash,
                                style = MaterialTheme.typography.bodySmall,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                        if (row.matchedFilters.isNotEmpty()) {
                            Text(
                                "Matched filters: ${row.matchedFilters.joinToString()}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}
