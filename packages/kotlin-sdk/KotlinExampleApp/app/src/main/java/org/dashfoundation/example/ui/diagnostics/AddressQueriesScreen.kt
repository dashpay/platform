package org.dashfoundation.example.ui.diagnostics

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.AddressBranchStateQuery
import org.dashfoundation.example.navigation.AddressCompactedBalanceChangesQuery
import org.dashfoundation.example.navigation.AddressRecentBalanceChangesQuery
import org.dashfoundation.example.navigation.AddressTrunkStateQuery
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.truncateMiddle

/**
 * Platform-address balance/nonce queries — port of
 * `AddressQueriesView.swift`'s single + batch address-info forms
 * (`dash_sdk_address_fetch_info` / `dash_sdk_addresses_fetch_infos`, now
 * bridged as `Sdk.addresses.fetchInfo` / `fetchInfos`).
 *
 * The Kotlin `Addresses` surface takes an address's storage bytes, so this
 * screen reads each address at the edge, as iOS does: a bech32m address of
 * any type (`tdash1…`/`dash1…`), which Rust reads
 * (`PlatformAddressText.storageBytes`), or the hex of the storage bytes (21
 * bytes for P2PKH or P2SH, 33 for P2PQKH or P2PQSH; e.g. the iOS "Use Hex
 * Test" fixtures). Rust refuses a malformed address with its reason.
 *
 * What also stays live: the locally-synced Platform addresses (Room
 * `platform_addresses`, written by BLAST address sync) render below the
 * forms so the screen doubles as an address browser.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AddressQueriesScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()

    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()

    val localAddresses by remember(network) {
        container.database.platformAddressDao().observeNonZeroBalancesByNetwork(network.ffiValue)
    }.collectAsStateWithLifecycle(initialValue = emptyList())

    var singleAddress by rememberSaveable { mutableStateOf("") }
    var batchAddresses by rememberSaveable { mutableStateOf("") }

    var singleLoading by remember { mutableStateOf(false) }
    var batchLoading by remember { mutableStateOf(false) }
    var singleResult by remember { mutableStateOf<String?>(null) }
    var batchResult by remember { mutableStateOf<String?>(null) }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Address Queries") },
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
            // The address-sync queries (ADDR-11), each on its own screen as in iOS's
            // AddressQueriesView; identifiers are Swift's.
            FormSection(title = "Address Sync") {
                AddressSyncQueryLinks.forEach { (title, subtitle, tag, route) ->
                    ListItem(
                        headlineContent = { Text(title) },
                        supportingContent = { Text(subtitle) },
                        modifier = Modifier
                            .clickable { navController.navigate(route) }
                            .testTag(tag),
                    )
                }
            }

            FormSection(title = "Get Address Info") {
                Text(
                    "Fetch balance and nonce for a single Platform address of any " +
                        "type, as bech32m or the hex of its storage bytes.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = singleAddress,
                    onValueChange = { singleAddress = it },
                    label = { Text("Address (bech32m or hex)") },
                    placeholder = { Text("tdash1… or 001234…") },
                    singleLine = true,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("addressQueries.singleAddress"),
                )
                SubmitButton(
                    text = "Fetch Info",
                    isLoading = singleLoading,
                    enabled = singleAddress.isNotBlank() && sdk != null && !singleLoading,
                    modifier = Modifier.testTag("addressQueries.fetchInfo"),
                ) {
                    val currentSdk = sdk ?: return@SubmitButton
                    val bytes = runCatching { addressStorageBytes(singleAddress) }.getOrElse {
                        singleResult = it.message ?: "Not an address."
                        return@SubmitButton
                    }
                    scope.launch {
                        singleLoading = true
                        singleResult = runCatching { currentSdk.addresses.fetchInfo(bytes) }
                            .fold(
                                onSuccess = { it ?: "Address not found on Platform." },
                                onFailure = { it.message ?: "Query failed." },
                            )
                        singleLoading = false
                    }
                }
                singleResult?.let { result ->
                    LabeledContent("Result", "")
                    Text(
                        result,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.testTag("addressQueries.singleResult"),
                    )
                }
            }

            FormSection(title = "Get Addresses Infos") {
                Text(
                    "Fetch balance and nonce for multiple Platform addresses " +
                        "(one per line, bech32m or hex; types and formats can be mixed).",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = batchAddresses,
                    onValueChange = { batchAddresses = it },
                    label = { Text("Addresses (one per line)") },
                    placeholder = { Text("tdash1…\n001234…") },
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("addressQueries.batchAddresses"),
                )
                SubmitButton(
                    text = "Fetch Infos",
                    isLoading = batchLoading,
                    enabled = batchAddresses.isNotBlank() && sdk != null && !batchLoading,
                    modifier = Modifier.testTag("addressQueries.fetchInfos"),
                ) {
                    val currentSdk = sdk ?: return@SubmitButton
                    val bytes = addressLinesStorageBytes(batchAddresses, arrayOf("\n", ","))
                        .getOrElse {
                            batchResult = it.message ?: "Not an address."
                            return@SubmitButton
                        }
                    scope.launch {
                        batchLoading = true
                        batchResult = runCatching { currentSdk.addresses.fetchInfos(bytes) }
                            .fold(
                                onSuccess = { it ?: "No address info returned." },
                                onFailure = { it.message ?: "Query failed." },
                            )
                        batchLoading = false
                    }
                }
                batchResult?.let { result ->
                    LabeledContent("Result", "")
                    Text(
                        result,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.testTag("addressQueries.batchResult"),
                    )
                }
            }

            AddressPublicKeysSection(sdk)

            FormSection(title = "Local Addresses (${localAddresses.size})") {
                Text(
                    "Platform addresses of this network's wallets with a non-zero " +
                        "balance in the local store (written by BLAST address sync).",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (localAddresses.isEmpty()) {
                    Text(
                        "No synced addresses with balance.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 8.dp),
                    )
                } else {
                    localAddresses.forEach { entry ->
                        LabeledContent(
                            label = truncateMiddle(entry.address, 14, 8),
                            value = "${entry.balance} credits",
                        )
                    }
                }
            }
        }
    }
}

/** Title, subtitle, Swift identifier and route of each address-sync query (ADDR-11). */
private val AddressSyncQueryLinks: List<AddressSyncQueryLink> = listOf(
    AddressSyncQueryLink(
        "Get Trunk State",
        "Fetch address tree trunk state for privacy-preserving sync",
        "addressQueries.getAddressesTrunkState",
        AddressTrunkStateQuery,
    ),
    AddressSyncQueryLink(
        "Get Branch State",
        "Query a specific branch of the address tree",
        "addressQueries.getAddressesBranchState",
        AddressBranchStateQuery(),
    ),
    AddressSyncQueryLink(
        "Get Recent Balance Changes",
        "Fetch address balance changes since a block height",
        "addressQueries.getRecentAddressBalanceChanges",
        AddressRecentBalanceChangesQuery,
    ),
    AddressSyncQueryLink(
        "Get Compacted Balance Changes",
        "Fetch compacted (merged) address balance changes",
        "addressQueries.getRecentCompactedAddressBalanceChanges",
        AddressCompactedBalanceChangesQuery,
    ),
)

private data class AddressSyncQueryLink(
    val title: String,
    val subtitle: String,
    val tag: String,
    val route: Any,
)
