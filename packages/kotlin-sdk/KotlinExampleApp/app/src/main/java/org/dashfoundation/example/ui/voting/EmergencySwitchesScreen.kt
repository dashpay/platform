package org.dashfoundation.example.ui.voting

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import java.time.ZoneId
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.EmergencySwitchVote
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.theme.appStatusColors

/**
 * Emergency switches (protocol version 16): where every switch stands, read-only. Port of
 * `EmergencySwitchesView.swift`, whose accessibility identifiers the testTags reuse.
 *
 * Lists exactly the switches `Sdk.emergencySwitches.snapshot()` returns, in its order: no
 * switch or switch name is known here, so a switch a later protocol version adds shows without
 * an app change. Each row shows the switch's state (off, paused or not), the share of evonodes
 * that flipped it, the pause tiers spent and, once a pause has ended, when it ended. Whether a
 * switch is paused is Rust's answer for the block that answered the read, whose height and
 * time are shown with the summary; the device clock decides nothing. A Refresh keeps the last
 * read, with its block, on screen until the new one returns. Flipping a switch is an evonode's
 * vote, cast on [EmergencySwitchVoteScreen].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EmergencySwitchesScreen(
    navController: NavHostController,
    model: EmergencySwitchesViewModel = viewModel(),
) {
    val appState = LocalAppState.current
    val sdk by appState.sdk.collectAsStateWithLifecycle()
    val locale = LocalConfiguration.current.locales[0]
    val zone = ZoneId.systemDefault()
    val state = model.state
    val reading = state == EmergencySwitchesState.Loading ||
        (state as? EmergencySwitchesState.Loaded)?.refreshing == true

    LaunchedEffect(sdk) {
        val current = sdk
        if (current == null) model.unavailable() else model.load(current) { readSnapshot(current) }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Emergency Switches") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                actions = {
                    IconButton(
                        onClick = {
                            val current = sdk ?: return@IconButton
                            model.load(current, force = true) { readSnapshot(current) }
                        },
                        enabled = sdk != null && !reading,
                        modifier = Modifier.testTag("emergencySwitches.refresh"),
                    ) {
                        if (reading) {
                            CircularProgressIndicator(modifier = Modifier.size(20.dp))
                        } else {
                            Icon(Icons.Default.Refresh, contentDescription = "Refresh")
                        }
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
            Text(
                "Evonodes flip a switch with a masternode vote. A share of them pauses the " +
                    "feature it gates for a bounded time, and a larger share turns it off " +
                    "until a later protocol version. Paused is Platform's answer for the " +
                    "block that answered this read.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedButton(
                onClick = { navController.navigate(EmergencySwitchVote) },
                modifier = Modifier.fillMaxWidth().testTag("emergencySwitches.vote"),
            ) { Text("Vote as an Evonode…") }
            when (state) {
                EmergencySwitchesState.Loading -> FormSection {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        modifier = Modifier.padding(vertical = 8.dp)
                            .testTag("emergencySwitches.loading"),
                    ) {
                        CircularProgressIndicator(modifier = Modifier.size(20.dp))
                        Text(
                            "Loading emergency switches…",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                is EmergencySwitchesState.Failed -> FormSection {
                    Text(
                        state.message,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(vertical = 8.dp)
                            .testTag("emergencySwitches.error"),
                    )
                    Text(
                        "Emergency switches exist from protocol version 16; a network at an " +
                            "earlier version refuses the read.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(bottom = 8.dp),
                    )
                }
                is EmergencySwitchesState.Loaded -> {
                    val snapshot = state.snapshot
                    val blockText = emergencySwitchesBlockText(snapshot, locale, zone)
                    val summary = EmergencySwitchesSummary.of(snapshot.switches)
                    if (summary == null) {
                        FormSection {
                            Text(
                                "No emergency switches at this protocol version",
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(top = 8.dp)
                                    .testTag("emergencySwitches.empty"),
                            )
                            EmergencySwitchesBlockLine(blockText)
                        }
                    } else {
                        FormSection(title = "Summary") {
                            Text(
                                summary.text,
                                style = MaterialTheme.typography.titleMedium,
                                color = if (summary.allClear) {
                                    appStatusColors.success
                                } else {
                                    MaterialTheme.colorScheme.error
                                },
                                modifier = Modifier.padding(top = 8.dp)
                                    .testTag("emergencySwitches.summary"),
                            )
                            EmergencySwitchesBlockLine(blockText)
                        }
                        FormSection(title = "Switches") {
                            snapshot.switches.forEachIndexed { index, status ->
                                if (index > 0) HorizontalDivider()
                                EmergencySwitchRowItem(EmergencySwitchRow.of(status, locale, zone))
                            }
                        }
                    }
                }
            }
        }
    }
}

private suspend fun readSnapshot(sdk: Sdk) = sdk.emergencySwitches.snapshot()

/** The block the read on screen describes, under the summary or the empty message. */
@Composable
private fun EmergencySwitchesBlockLine(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(top = 4.dp, bottom = 8.dp)
            .testTag("emergencySwitches.block"),
    )
}

/** One switch: its name, its state and the evonodes' share. */
@Composable
private fun EmergencySwitchRowItem(row: EmergencySwitchRow) {
    val stateColor: Color = when (row.condition) {
        EmergencySwitchCondition.OFF -> MaterialTheme.colorScheme.error
        EmergencySwitchCondition.PAUSED -> appStatusColors.warning
        EmergencySwitchCondition.NOT_PAUSED -> appStatusColors.success
    }
    ListItem(
        headlineContent = { Text(row.title) },
        supportingContent = {
            Column {
                Text(
                    row.name,
                    style = MaterialTheme.typography.labelSmall
                        .copy(fontFamily = FontFamily.Monospace),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    row.state,
                    style = MaterialTheme.typography.bodyMedium,
                    color = stateColor,
                    modifier = Modifier.testTag("emergencySwitches.row.${row.name}.state"),
                )
                Text(
                    row.flipped,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.testTag("emergencySwitches.row.${row.name}.share"),
                )
                Text(
                    row.pauseTiers,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.testTag("emergencySwitches.row.${row.name}.pauseTiers"),
                )
                row.lastPause?.let {
                    Text(
                        it,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("emergencySwitches.row.${row.name}.lastPauseEnded"),
                    )
                }
            }
        },
        colors = ListItemDefaults.colors(containerColor = Color.Transparent),
        modifier = Modifier.testTag("emergencySwitches.row.${row.name}"),
    )
}
