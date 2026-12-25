package org.dashfoundation.example.ui.masternodes

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.wallet.MasternodeLocateMatch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.MasternodePlatformLookup
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.TrackedMasternodeDetail
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.HoldSecureWindow
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.toHex

/**
 * Find a masternode no wallet here owns, follow it, and list the ones
 * already followed: port of `TrackedMasternodesView.swift` (SwiftExampleApp,
 * dashpay/platform#7743). Rust reads the
 * search text, does the lookup and keeps the registry
 * (`PlatformWalletManager.locateMasternode`, `trackMasternode`,
 * `trackedMasternodes`); this screen shows what it answers.
 *
 * The search text may be a private key, so the field is masked, the window
 * refuses screenshots while the screen is shown, and the text is kept in the
 * view model's memory only: see [TrackedMasternodesViewModel].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TrackedMasternodesScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val model: TrackedMasternodesViewModel = viewModel()

    // Each time the screen appears, and when the manager (so the network) changes.
    LaunchedEffect(manager) {
        model.bind(manager, manager?.let(::ManagerTrackedMasternodeCalls))
    }
    DisposableEffect(model) {
        onDispose { model.screenLeft() }
    }
    HoldSecureWindow()

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Tracked Masternodes") },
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
                .imePadding()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            SearchSection(model)
            model.result?.let { MatchesSection(model, it) }
            TrackedSection(model) { record ->
                navController.navigate(TrackedMasternodeDetail(record.proTxHash.toHex()))
            }
        }
    }
}

@Composable
private fun SearchSection(model: TrackedMasternodesViewModel) {
    FormSection(title = "Find a Masternode") {
        OutlinedTextField(
            value = model.searchText,
            onValueChange = model::onSearchTextChange,
            label = { Text("proTxHash, service address or key") },
            singleLine = true,
            enabled = !model.searching && model.hasManager,
            // Masked: the text may be a private key.
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None,
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Password,
            ),
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternodes.searchField"),
        )
        Row(
            modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "Look up owner and payout keys on Platform",
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
            )
            Switch(
                checked = model.searchPlatform,
                onCheckedChange = { model.searchPlatform = it },
                enabled = !model.searching,
                modifier = Modifier.testTag("trackedMasternodes.searchPlatformToggle"),
            )
        }
        SubmitButton(
            text = "Find",
            isLoading = model.searching,
            enabled = model.hasManager && model.searchText.isNotEmpty(),
            modifier = Modifier.fillMaxWidth().testTag("trackedMasternodes.searchButton"),
            onClick = model::search,
        )
        model.searchError?.let { ErrorText(it, "trackedMasternodes.searchError") }
        Note(
            "A key is used for this search only and is never stored. " +
                "The Platform lookup shows the key's hash to a node.",
        )
    }
}

@Composable
private fun MatchesSection(model: TrackedMasternodesViewModel, result: MasternodeLocateResult) {
    FormSection(title = "Matches") {
        if (result.matches.isEmpty()) {
            Note(
                "No masternode on the current list matches.",
                Modifier.testTag("trackedMasternodes.noMatches"),
            )
            if (result.platformLookup == MasternodePlatformLookup.NOT_REQUESTED) {
                Note("Owner and payout keys are found only with the Platform lookup on.")
            }
        }
        if (result.platformLookup == MasternodePlatformLookup.UNAVAILABLE) {
            Text(
                "The Platform lookup failed, so owner and payout keys were not checked. " +
                    result.platformError.orEmpty(),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.tertiary,
                modifier = Modifier.testTag("trackedMasternodes.platformLookupError"),
            )
        }
        if (result.matches.any { it.inWalletId == null && !model.isTracked(it) }) {
            OutlinedTextField(
                value = model.labelText,
                onValueChange = { model.labelText = it },
                label = { Text("Label (optional)") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth().testTag("trackedMasternodes.labelField"),
            )
        }
        result.matches.forEachIndexed { index, match ->
            if (index > 0) HorizontalDivider()
            MatchRow(
                match = match,
                isTracked = model.isTracked(match),
                trackEnabled = !model.tracking,
                onTrack = { model.track(match) },
            )
        }
        model.trackError?.let { ErrorText(it, "trackedMasternodes.trackError") }
    }
}

@Composable
private fun MatchRow(
    match: MasternodeLocateMatch,
    isTracked: Boolean,
    trackEnabled: Boolean,
    onTrack: () -> Unit,
) {
    val short = MasternodeDisplay.proTxHashShort(match.proTxHash)
    Column(Modifier.fillMaxWidth().padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(
                MasternodeDisplay.typeName(match.isEvonode),
                style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.weight(1f),
            )
            when {
                match.inWalletId != null ->
                    Note("Already in a wallet", Modifier.testTag("trackedMasternodes.matchNote.$short"))
                isTracked ->
                    Note("Already tracked", Modifier.testTag("trackedMasternodes.matchNote.$short"))
                else -> OutlinedButton(
                    onClick = onTrack,
                    enabled = trackEnabled,
                    modifier = Modifier.testTag("trackedMasternodes.track.$short"),
                ) { Text("Track") }
            }
        }
        Note(match.serviceAddress ?: "No service address")
        Row(Modifier.fillMaxWidth()) {
            Text(
                short,
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f),
            )
            // A match is on the current list, so it is active or PoSe-banned.
            Note(MasternodeDisplay.statusName(if (match.isValid) 0 else 1))
        }
        if (match.matchedKeys.isNotEmpty()) {
            Note(
                "Key role: " + match.matchedKeys.joinToString(", ", transform = MasternodeDisplay::roleName),
                Modifier.testTag("trackedMasternodes.matchKeyRoles.$short"),
            )
        }
    }
}

@Composable
private fun TrackedSection(model: TrackedMasternodesViewModel, onOpen: (PlatformMasternode) -> Unit) {
    FormSection(title = "Tracked") {
        model.listError?.let { ErrorText(it, "trackedMasternodes.listError") }
        if (model.records.isEmpty()) {
            Note(
                "No tracked masternodes. Find one above to follow it.",
                Modifier.testTag("trackedMasternodes.empty"),
            )
        }
        model.records.forEachIndexed { index, record ->
            if (index > 0) HorizontalDivider()
            TrackedRow(record) { onOpen(record) }
        }
        if (model.hasManager && !model.durable) {
            Note("Tracked masternodes are forgotten when the app closes.")
        }
    }
}

@Composable
private fun TrackedRow(record: PlatformMasternode, onClick: () -> Unit) {
    val short = MasternodeDisplay.proTxHashShort(record.proTxHash)
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(vertical = 8.dp)
            .testTag("trackedMasternodes.row.$short"),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(Modifier.fillMaxWidth()) {
            Text(
                record.label ?: "No label",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = if (record.label == null) {
                    MaterialTheme.colorScheme.onSurfaceVariant
                } else {
                    MaterialTheme.colorScheme.onSurface
                },
                modifier = Modifier.weight(1f),
            )
            Text(
                MasternodeDisplay.typeName(record.isEvonode),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.primary,
            )
        }
        Note(record.serviceAddress ?: "No service address")
        Row(Modifier.fillMaxWidth()) {
            Text(
                short,
                style = MaterialTheme.typography.bodySmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.weight(1f),
            )
            Note(MasternodeDisplay.statusName(record.status))
        }
    }
}

/** A secondary line of a tracked masternode screen. */
@Composable
internal fun Note(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier,
    )
}

/** An error line of a tracked masternode screen, under [tag]. */
@Composable
internal fun ErrorText(text: String, tag: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.error,
        modifier = Modifier.testTag(tag),
    )
}
