package org.dashfoundation.example.ui.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.state.AppState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent

/**
 * Settings tab root — port of `SettingsView` + `OptionsView.swift`'s
 * Network section. Network switching rebuilds the SDK (new manager
 * instance, never reconfiguration); the picker is disabled while a switch
 * is in flight. Devnet needs a devnet name or a quorum URL (persisted, iOS
 * `platformDevnetName` / `platformQuorumURL`); its fields show on devnet and
 * after a failed switch to it, so they can be filled before picking Devnet.
 *
 * The SPV-peers, Platform-overrides, faucet, and data-management sections
 * attach in B-M1's follow-up as their backing services land.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(navController: NavHostController) {
    val appState = LocalAppState.current
    val container = org.dashfoundation.example.di.LocalAppContainer.current
    val scope = rememberCoroutineScope()

    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val isLoading by appState.isLoading.collectAsStateWithLifecycle()
    // Gate the network picker while a registration holds a slot — switching
    // networks mid-flight tears down the FFI manager and would abort the
    // in-flight call (← RegistrationCoordinator.hasInFlightRegistrations
    // driving the picker's `.disabled(_:)`). Observe the coordinator map so
    // the gate re-evaluates as phases change.
    val controllers by container.registrationCoordinator.controllers.collectAsStateWithLifecycle()
    val registrationInFlight = remember(controllers) {
        controllers.values.any { it.phase.value.isActive }
    }
    val errorMessage by appState.errorMessage.collectAsStateWithLifecycle()
    val useDocker by appState.useDockerSetup.collectAsStateWithLifecycle()

    val devnetName by appState.devnetName.collectAsStateWithLifecycle()
    val devnetQuorumUrl by appState.devnetQuorumUrl.collectAsStateWithLifecycle()
    // ← OptionsView.swift `devnetSettingsNeeded`: a failed switch to
    // Devnet keeps the app on the old network and shows the devnet fields.
    var devnetSettingsNeeded by remember { mutableStateOf(false) }
    var showAbout by remember { mutableStateOf(false) }

    Scaffold(
        topBar = { TopAppBar(title = { Text("Settings") }) },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Network") {
                AccessiblePicker(
                    label = "Network",
                    options = Network.entries,
                    selected = network,
                    optionLabel = { it.displayName },
                    testTag = "settings.networkPicker",
                    // A switch waits for an SDK build already running (a
                    // devnet Apply); picking during it would queue a second.
                    enabled = !isLoading,
                ) { selected ->
                    // Ignore selection while a registration is in flight — the
                    // note below explains why (1:1 with the iOS disabled gate).
                    if (registrationInFlight) return@AccessiblePicker
                    scope.launch {
                        // A failed build leaves the app on the old network
                        // and is reported through AppState.errorMessage
                        // (the alert below), so it must not escape here.
                        try {
                            appState.switchNetwork(selected)
                            devnetSettingsNeeded = false
                        } catch (e: CancellationException) {
                            throw e
                        } catch (_: Exception) {
                            devnetSettingsNeeded = selected == Network.DEVNET
                        }
                    }
                }
                if (registrationInFlight) {
                    Text(
                        "Network switching is locked while an identity registration is in progress.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("settings.networkLocked"),
                    )
                }
                if (isLoading) {
                    Text(
                        "Switching network…",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 6.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("Use local dashmate (Docker)")
                    Switch(
                        checked = useDocker,
                        onCheckedChange = { appState.setUseDockerSetup(it) },
                    )
                }
                if (network == Network.DEVNET || devnetSettingsNeeded) {
                    if (network != Network.DEVNET) {
                        Text(
                            "Switching to Devnet failed. Fix these settings, then pick Devnet again.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                    androidx.compose.material3.OutlinedTextField(
                        value = devnetName,
                        onValueChange = { appState.setDevnetName(it) },
                        label = { Text("Devnet Name") },
                        placeholder = { Text("e.g. palmatum (dashd -devnet=<name>)") },
                        modifier = Modifier.fillMaxWidth().testTag("settings.devnetName"),
                        singleLine = true,
                    )
                    val devnetQuorumUrlNotHttps = devnetQuorumUrl.isNotBlank() &&
                        !AppState.isHttpsUrlWithHost(devnetQuorumUrl)
                    androidx.compose.material3.OutlinedTextField(
                        value = devnetQuorumUrl,
                        onValueChange = { appState.setDevnetQuorumUrl(it) },
                        label = { Text("Quorum URL (optional)") },
                        placeholder = {
                            Text(
                                if (devnetName.isNotBlank()) {
                                    "https://quorums.${devnetName.trim()}.networks.dash.org"
                                } else {
                                    "https://quorums.<name>.networks.dash.org"
                                },
                            )
                        },
                        isError = devnetQuorumUrlNotHttps,
                        supportingText = if (devnetQuorumUrlNotHttps) {
                            { Text(AppState.DEVNET_QUORUM_URL_NOT_HTTPS) }
                        } else {
                            null
                        },
                        modifier = Modifier.fillMaxWidth().testTag("settings.devnetQuorumUrl"),
                        singleLine = true,
                    )
                    Text(
                        "The devnet name is required to start SPV. DAPI nodes and SPV peers " +
                            "are discovered from {Quorum URL}/masternodes; an empty URL uses " +
                            "https://quorums.<name>.networks.dash.org.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (network == Network.DEVNET) {
                        // ← OptionsView.swift rebuilds the SDK when a devnet
                        // field changed; here that is an explicit button.
                        androidx.compose.material3.OutlinedButton(
                            onClick = {
                                scope.launch {
                                    try {
                                        appState.applyDevnetSettings()
                                    } catch (e: CancellationException) {
                                        throw e
                                    } catch (_: Exception) {
                                        // Reported through AppState.errorMessage.
                                    }
                                }
                            },
                            enabled = !isLoading && !registrationInFlight,
                            modifier = Modifier.testTag("settings.devnetApply"),
                        ) { Text("Apply Devnet Settings") }
                    }
                }
            }

            // Quorum source (← OptionsView.swift's "Quorum Source" picker and
            // "Proof Quorum Source" indicator).
            FormSection(title = "Quorum Source") {
                val quorumMode by appState.quorumMode.collectAsStateWithLifecycle()
                val quorumSource by appState.quorumSource.collectAsStateWithLifecycle()
                AccessiblePicker(
                    label = "Quorum Source",
                    options = AppState.QuorumMode.entries,
                    selected = quorumMode,
                    optionLabel = { it.label },
                    testTag = "settings.quorumMode",
                    // The SDK a rebuild is creating takes the mode it read
                    // before publishing; a pick meanwhile would miss it.
                    enabled = !isLoading,
                ) { selected ->
                    appState.setQuorumMode(selected)
                }
                Text(
                    "Which quorum public-key source to use for Platform proof verification, " +
                        "applied live. Auto: SPV once its masternode list is synced, trusted " +
                        "before that and for any key SPV cannot serve; losing the SPV peers " +
                        "falls back to trusted. SPV: force SPV now (proofs fail closed whenever " +
                        "SPV is not synced; no trusted fallback). Trusted: force the trusted " +
                        "HTTP quorum service.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                LabeledContent(
                    label = "Proof Quorum Source",
                    value = when (quorumSource) {
                        Sdk.QuorumSource.SPV -> "SPV"
                        Sdk.QuorumSource.TRUSTED -> "Trusted (HTTP)"
                        Sdk.QuorumSource.CUSTOM -> "Custom"
                    },
                    modifier = Modifier.testTag("settings.quorumSource"),
                )
                Text(
                    "The source the SDK asks first. In Auto it switches to SPV once the " +
                        "masternode list has synced (start SPV from the Sync tab); keys SPV " +
                        "cannot serve still come from the trusted service.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            // SPV peer override (← OptionsView.swift's "Use Custom SPV
            // Peers" toggle + peers field; read by the Sync tab's Start).
            FormSection(title = "SPV Peers") {
                val useLocalCore by appState.useLocalhostCore.collectAsStateWithLifecycle()
                val localPeers by appState.localCorePeers.collectAsStateWithLifecycle()
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 6.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text("Use custom SPV peers")
                    Switch(
                        checked = useLocalCore,
                        onCheckedChange = { appState.setUseLocalhostCore(it) },
                        modifier = Modifier.testTag("settings.useLocalhostCore"),
                    )
                }
                if (useLocalCore) {
                    androidx.compose.material3.OutlinedTextField(
                        value = localPeers,
                        onValueChange = { appState.setLocalCorePeers(it) },
                        label = { Text("Peers (IP:port, comma-separated; IPv6 as [address]:port)") },
                        placeholder = { Text("10.0.2.2:20301") },
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("settings.localCorePeers"),
                        singleLine = true,
                    )
                    Text(
                        "On the Android emulator, the host machine is 10.0.2.2 " +
                            "(not 127.0.0.1).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }

            // Data section — mirrors OptionsView.swift's Data section
            // (Storage / Keychain / Wallet Memory / Banned Addresses /
            // Manage Local Data).
            FormSection(title = "Data") {
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.DataManagement) },
                ) {
                    Text("Data Management")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.StorageExplorer) },
                ) {
                    Text("Storage Explorer")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.KeystoreExplorer) },
                    modifier = Modifier.testTag("settings.keystoreExplorer"),
                ) {
                    Text("Keystore Explorer")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.WalletMemoryExplorer) },
                    modifier = Modifier.testTag("settings.walletMemoryExplorer"),
                ) {
                    Text("Wallet Memory Explorer")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.BannedAddresses) },
                    modifier = Modifier.testTag("settings.bannedAddresses"),
                ) {
                    Text("Banned Addresses")
                }
            }

            // Platform section — mirrors OptionsView.swift's Platform
            // section (Contracts / Queries / State Transitions + SDK
            // status), with Diagnostics as the run-all-queries entry point.
            // Contracts is demoted here from a top-level tab, matching iOS
            // hosting it as the first Platform NavigationLink.
            FormSection(title = "Platform") {
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.ContractsHome) },
                    modifier = Modifier.testTag("settings.contracts"),
                ) {
                    Text("Contracts")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.QueriesList) },
                    modifier = Modifier.testTag("settings.queries"),
                ) {
                    Text("Queries")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.StateTransitions) },
                    modifier = Modifier.testTag("settings.stateTransitions"),
                ) {
                    Text("State Transitions")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.Diagnostics) },
                    modifier = Modifier.testTag("settings.diagnostics"),
                ) {
                    Text("Diagnostics")
                }
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.AppTransition) },
                    modifier = Modifier.testTag("settings.appTransition"),
                ) {
                    Text("App Transition (developer)")
                }
            }

            // Calls a wallet app makes that no everyday flow here needs.
            FormSection(title = "Developer") {
                androidx.compose.material3.TextButton(
                    onClick = { navController.navigate(org.dashfoundation.example.navigation.SignedCorePayment) },
                    modifier = Modifier.testTag("settings.signedCorePayment"),
                ) {
                    Text("Signed Core Payment")
                }
            }

            FormSection(title = "About") {
                androidx.compose.material3.TextButton(
                    onClick = { showAbout = true },
                    modifier = Modifier.testTag("settings.about"),
                ) {
                    Text("About Dash SDK Example")
                }
                LabeledContent("SDK version", Sdk.version())
                LabeledContent(
                    "Shielded support",
                    if (Sdk.hasShielded()) "Enabled" else "Disabled",
                )
            }
        }
    }

    if (showAbout) {
        AboutSheet(onDismiss = { showAbout = false })
    }

    ErrorAlertDialog(message = errorMessage, onDismiss = { appState.clearError() })
}
