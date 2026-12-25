package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.AddressQueries
import org.dashfoundation.example.navigation.BlockExplorer
import org.dashfoundation.example.navigation.DecisionProposalsList
import org.dashfoundation.example.navigation.Diagnostics
import org.dashfoundation.example.navigation.DpnsTest
import org.dashfoundation.example.navigation.EmergencySwitchesList
import org.dashfoundation.example.navigation.GroveDbPathElements
import org.dashfoundation.example.navigation.LiveEvents
import org.dashfoundation.example.navigation.MultipleChoiceProposalsList
import org.dashfoundation.example.navigation.QueryDetail
import org.dashfoundation.example.navigation.TransitionStatusCheck
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.prettyPrintJson

/**
 * Platform-queries explorer — the Kotlin counterpart of
 * `QueryDetailView.swift` (a dynamic parameter form + execute + JSON
 * result) with a small list screen standing in for the iOS
 * `PlatformQueriesView` entry point. The registry ([QUERY_REGISTRY] in
 * `QueryRegistry.kt`) covers the queries the Kotlin SDK's read surface
 * exposes today; the iOS view routes ~40 more (contested resources,
 * epochs, groups, tokens, …) that wait on their JNI exports. The two iOS
 * categories with dedicated destinations map the same way here:
 * Addresses → [AddressQueries], Diagnostics → [Diagnostics].
 */

/** Grouped list of runnable queries (← the `PlatformQueriesView` role). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QueriesListScreen(navController: NavHostController) {
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Platform Queries") },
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
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            QUERY_REGISTRY.forEach { query ->
                ListItem(
                    headlineContent = { Text(query.label) },
                    supportingContent = {
                        Text(query.description, style = MaterialTheme.typography.bodySmall)
                    },
                    modifier = Modifier
                        .clickable {
                            navController.navigate(QueryDetail(query.name))
                        }
                        .testTag("queries.row.${query.name}"),
                )
            }

            // Categories with dedicated destinations, mirroring the iOS
            // list (System → GroveDBPathElementsView, Addresses →
            // AddressQueriesView, Diagnostics → DiagnosticsView's
            // "Run All Queries").
            ListItem(
                headlineContent = { Text("GroveDB Path Elements") },
                supportingContent = {
                    Text(
                        "Raw GroveDB path-elements query (SYS-06)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(GroveDbPathElements) }
                    .testTag("queries.row.groveDbPathElements"),
            )
            ListItem(
                headlineContent = { Text("Address Queries") },
                supportingContent = {
                    Text(
                        "Platform address balance and nonce queries",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(AddressQueries) }
                    .testTag("queries.row.addressQueries"),
            )
            ListItem(
                headlineContent = { Text("Decision Proposals") },
                supportingContent = {
                    Text(
                        "Browse, file, edit and vote on yes/no questions put to the " +
                            "masternodes (protocol version 15)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(DecisionProposalsList) }
                    .testTag("votingQueries.decisionProposalsLink"),
            )
            ListItem(
                headlineContent = { Text("Emergency Switches") },
                supportingContent = {
                    Text(
                        "Where each evonode-voted switch that pauses or turns off a Platform " +
                            "feature stands (protocol version 16)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(EmergencySwitchesList) }
                    .testTag("votingQueries.emergencySwitchesLink"),
            )
            ListItem(
                headlineContent = { Text("Multiple Choice Proposals") },
                supportingContent = {
                    Text(
                        "Browse, file and edit questions answered by the choices entered " +
                            "for them, enter choices and vote among them (protocol " +
                            "version 15)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(MultipleChoiceProposalsList) }
                    .testTag("votingQueries.multipleChoiceProposalsLink"),
            )
            ListItem(
                headlineContent = { Text("Block Explorer") },
                supportingContent = {
                    Text(
                        "Read blocks with their state transitions, open one, and find an " +
                            "identity's transitions in it (protocol version 15)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(BlockExplorer) }
                    .testTag("epochQueries.browseBlocksLink"),
            )
            ListItem(
                headlineContent = { Text("Transition Status Checker") },
                supportingContent = {
                    Text(
                        "Public transitions only: the hash goes to the app's nodes. Paste a " +
                            "state transition hash to see whether a proved block holds it, " +
                            "with its result (protocol version 15)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(TransitionStatusCheck) }
                    .testTag("systemQueries.checkTransitionStatusLink"),
            )
            ListItem(
                headlineContent = { Text("Live Events") },
                supportingContent = {
                    Text(
                        "Subscribe to committed state transitions on a contract or on the " +
                            "active wallet's platform addresses, and resume from the saved " +
                            "height (protocol version 16)",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(LiveEvents) }
                    .testTag("systemQueries.liveEventsLink"),
            )
            ListItem(
                headlineContent = { Text("Run All Queries") },
                supportingContent = {
                    Text(
                        "Execute all bridged queries with test data to verify connectivity",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(Diagnostics) }
                    .testTag("queries.row.runAllQueries"),
            )
            // ← PlatformQueriesView's Diagnostics category, beside Run All Queries
            ListItem(
                headlineContent = { Text("Test DPNS Native Queries") },
                supportingContent = {
                    Text(
                        "Check whether a name is available, as it is typed",
                        style = MaterialTheme.typography.bodySmall,
                    )
                },
                modifier = Modifier
                    .clickable { navController.navigate(DpnsTest) }
                    .testTag("queries.row.testDPNSQueries"),
            )
        }
    }
}

/** One query's parameter form + execute + result (← `QueryDetailView.swift`). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QueryDetailScreen(
    queryName: String,
    navController: NavHostController,
) {
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val sdk by appState.sdk.collectAsStateWithLifecycle()

    val query = remember(queryName) { QUERY_REGISTRY.firstOrNull { it.name == queryName } }

    val inputs = remember(queryName) { mutableStateMapOf<String, String>() }
    var isLoading by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<String?>(null) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    val submissions = remember(queryName) { Submissions() }
    val resultFollowsInputs = query?.resultFollowsInputs == true

    // An input-bound result, or one still being read, answered the replaced SDK
    val connection = rememberConnection(sdk) {
        if (resultFollowsInputs) {
            submissions.invalidate()
            result = null
            errorMessage = null
            isLoading = false
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(query?.label ?: queryName) },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        val current = query ?: run {
            Text(
                "Unknown query: $queryName",
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.padding(padding).padding(16.dp),
            )
            return@Scaffold
        }

        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Description") {
                Text(current.description, style = MaterialTheme.typography.bodyMedium)
            }

            current.privacyNote?.let { note ->
                Text(
                    note,
                    style = MaterialTheme.typography.bodyMedium,
                    color = UnprovedOrange,
                    modifier = Modifier.testTag("queryDetail.privacyNote"),
                )
            }

            if (current.inputs.isNotEmpty()) {
                FormSection(title = "Parameters") {
                    current.inputs.forEach { input ->
                        OutlinedTextField(
                            value = inputs[input.name] ?: "",
                            onValueChange = {
                                inputs[input.name] = it
                                if (current.resultFollowsInputs) {
                                    // The result shown, and a read running, answer the old inputs
                                    submissions.invalidate()
                                    result = null
                                    errorMessage = null
                                    isLoading = false
                                }
                            },
                            label = {
                                Text(input.label + if (input.required) " *" else "")
                            },
                            placeholder = { Text(input.placeholder) },
                            enabled = !isLoading,
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 4.dp)
                                .testTag("queryDetail.input.${input.name}"),
                        )
                    }
                }
            }

            val requiredFilled = current.inputs
                .filter { it.required }
                .all { !inputs[it.name].isNullOrBlank() }

            SubmitButton(
                text = "Execute Query",
                isLoading = isLoading,
                enabled = requiredFilled,
                modifier = Modifier.testTag("queryDetail.executeButton"),
            ) {
                val currentSdk = sdk
                if (currentSdk == null) {
                    errorMessage = "SDK not initialized"
                    return@SubmitButton
                }
                // Built from the inputs as they are now, so an edit made before the read
                // runs cannot change what it sends
                val submitted = current.inputs.associate { it.name to (inputs[it.name] ?: "").trim() }
                val submission = submissions.submit()
                val readConnection = connection.value
                scope.launch {
                    isLoading = true
                    errorMessage = null
                    result = null
                    val response = runCatching { current.execute(currentSdk, submitted) }
                    // An input-bound read edited or re-pointed since it started answers nothing
                    // on screen
                    if (current.resultFollowsInputs &&
                        (!submissions.isCurrent(submission) || connection.value != readConnection)
                    ) {
                        return@launch
                    }
                    response
                        .onSuccess { result = it?.let { json -> prettyPrintJson(json) } ?: "null" }
                        .onFailure { errorMessage = it.message ?: "Query failed" }
                    isLoading = false
                }
            }

            errorMessage?.let { message ->
                FormSection(title = "Error") {
                    Text(
                        message,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.testTag("queryDetail.errorText"),
                    )
                }
            }

            result?.let { text ->
                FormSection(title = "Result") {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                    ) {
                        Text(
                            text,
                            style = MaterialTheme.typography.bodySmall,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.testTag("queryDetail.resultText"),
                        )
                    }
                }
            }
        }
    }
}
