package org.dashfoundation.example.ui.voting

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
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
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.createSavedStateHandle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import java.time.ZoneId
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.voting.EmergencySwitchFlip
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus
import org.dashfoundation.example.BuildConfig
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ConfirmedReleaseButton
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.HoldSecureWindow
import org.dashfoundation.example.ui.components.SubmitButton

/** [EmergencySwitchReads] over a live SDK. */
private class SdkEmergencySwitchReads(private val sdk: Sdk) : EmergencySwitchReads {
    override suspend fun switches(): List<EmergencySwitchStatus> = sdk.emergencySwitches.snapshot().switches

    override suspend fun flips(
        emergencySwitch: String,
        startAfter: ByteArray?,
        limit: Int,
    ): List<EmergencySwitchFlip> = sdk.emergencySwitches.flips(emergencySwitch, startAfter, limit)
}

/**
 * An evonode's vote to flip one emergency switch, or to take its flip back,
 * and the evonodes that flipped it (protocol version 16), over
 * `Sdk.emergencySwitches.vote` and `.flips`.
 *
 * The voter is picked in the shared [MasternodeVoterSection]: a loaded
 * evonode identity signs with its stored voting key, and only a debug build
 * also takes a typed one. Platform decides whether the vote counts (only an
 * evonode's does) and how often it may change. Each vote is confirmed with
 * its effect first, since enough flips pause a feature for the whole network.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EmergencySwitchVoteScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()
    val model: EmergencySwitchVoteViewModel = viewModel()
    val vote: HeldVoteViewModel = viewModel { HeldVoteViewModel(createSavedStateHandle()) }
    var voter by remember { mutableStateOf<MasternodeVoter?>(null) }
    // True to flip, false to take a flip back, null while nothing is asked.
    var confirming by remember { mutableStateOf<Boolean?>(null) }

    LaunchedEffect(sdk) { model.bind(sdk, sdk?.let(::SdkEmergencySwitchReads)) }
    LaunchedEffect(vote.recorded) { if (vote.recorded > 0) model.refresh() }
    // Leaving would forget a running vote.
    BackHandler(enabled = vote.isBusy) {}
    // Only a debug build can show a raw voting key field.
    if (BuildConfig.DEBUG) HoldSecureWindow()

    fun cast(flip: Boolean) {
        val currentSdk = sdk ?: return
        val picked = voter?.takeIf { it.canCast } ?: return
        val emergencySwitch = model.selected ?: return
        var call = MasternodeVoteCall { proTxHash, signer, _ ->
            currentSdk.emergencySwitches.vote(emergencySwitch, flip, proTxHash, signer)
        }
        // Debug builds only: the raw-key call is not reachable in a release build.
        if (BuildConfig.DEBUG) {
            call = call.allowingTypedKey { proTxHash, votingPrivateKey ->
                currentSdk.emergencySwitches.vote(emergencySwitch, flip, proTxHash, votingPrivateKey)
            }
        }
        vote.submit {
            call.run(picked, container)
            "Vote accepted by Platform: ${if (flip) "flipped" else "flip withdrawn"}."
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Vote on a Switch") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !vote.isBusy) {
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
            FormSection(title = "Switch") { SwitchPicker(model, enabled = !vote.isBusy) }

            FormSection {
                MasternodeVoterSection(
                    testTagPrefix = "emergencySwitchVote",
                    onVoterChange = { voter = it },
                    enabled = !vote.isBusy,
                )
                Caption("Only an evonode's vote counts.")
            }

            val canVote = vote.permitsVote && sdk != null && model.selected != null && voter?.canCast == true
            SubmitButton(
                text = "Flip Switch…",
                isLoading = vote.isBusy,
                enabled = canVote,
                modifier = Modifier.fillMaxWidth().testTag("emergencySwitchVote.flip"),
            ) { confirming = true }
            OutlinedButton(
                onClick = { confirming = false },
                enabled = canVote,
                modifier = Modifier.fillMaxWidth().testTag("emergencySwitchVote.withdraw"),
            ) { Text("Withdraw Flip…") }
            vote.message?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (vote.messageIsError) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.primary
                    },
                    modifier = Modifier.testTag("emergencySwitchVote.result"),
                )
            }
            if (vote.isHeld) VoteReleaseButton("emergencySwitchVote", vote)

            FormSection(title = "Evonodes' Flips") { Flips(model) }
        }
    }

    confirming?.let { flip ->
        VoteConfirmation(
            flip = flip,
            title = model.selected?.let(::switchTitle).orEmpty(),
            onConfirm = {
                confirming = null
                cast(flip)
            },
            onDismiss = { confirming = null },
        )
    }
}

/** The confirmed release of [vote]'s hold, under `<testTagPrefix>.release`. */
@Composable
internal fun VoteReleaseButton(testTagPrefix: String, vote: HeldVoteViewModel) {
    ConfirmedReleaseButton(
        testTag = "$testTagPrefix.release",
        label = HeldVoteViewModel.RELEASE_LABEL,
        dialogTitle = HeldVoteViewModel.RELEASE_DIALOG_TITLE,
        dialogText = HeldVoteViewModel.RELEASE_DIALOG_TEXT,
        onRelease = vote::release,
    )
}

@Composable
private fun SwitchPicker(model: EmergencySwitchVoteViewModel, enabled: Boolean) {
    val status = model.selectedStatus
    if (status != null) {
        AccessiblePicker(
            label = "Emergency switch",
            options = model.switches,
            selected = status,
            optionLabel = { switchTitle(it.emergencySwitch) },
            testTag = "emergencySwitchVote.switch",
            optionTestTag = { "emergencySwitchVote.switch.${it.emergencySwitch}" },
            enabled = enabled,
            onSelected = { model.select(it.emergencySwitch) },
        )
        val locale = LocalConfiguration.current.locales[0]
        val row = EmergencySwitchRow.of(status, locale, ZoneId.systemDefault())
        Caption("${row.state} · ${row.flipped}")
    } else if (model.switchesError == null) {
        Caption("Loading emergency switches…")
    }
    model.switchesError?.let { ErrorLine(it, "emergencySwitchVote.switchError") }
}

@Composable
private fun Flips(model: EmergencySwitchVoteViewModel) {
    val flips = model.flips
    Column(Modifier.fillMaxWidth().testTag("emergencySwitchVote.flips")) {
        if (flips?.isEmpty() == true) Caption("No evonode has voted on this switch.")
        flips.orEmpty().forEachIndexed { index, flip ->
            if (index > 0) HorizontalDivider()
            Column(Modifier.padding(vertical = 6.dp)) {
                SelectionContainer {
                    Text(
                        flip.proTxHash,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                Caption(emergencySwitchFlipText(flip))
            }
        }
    }
    model.flipsError?.let { ErrorLine(it, "emergencySwitchVote.flipsError") }
    OutlinedButton(
        onClick = model::refresh,
        enabled = !model.flipsLoading,
        modifier = Modifier.fillMaxWidth().testTag("emergencySwitchVote.flips.refresh"),
    ) { Text(if (model.flipsLoading) "Loading…" else "Refresh") }
    if (model.hasMoreFlips) {
        OutlinedButton(
            onClick = model::loadMoreFlips,
            enabled = !model.flipsLoading,
            modifier = Modifier.fillMaxWidth().testTag("emergencySwitchVote.flips.more"),
        ) { Text("Load More") }
    }
    Caption("Each pro_tx_hash is in wire order, the reverse of the hex Core displays.")
}

@Composable
private fun VoteConfirmation(flip: Boolean, title: String, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    val tag = if (flip) "emergencySwitchVote.flip" else "emergencySwitchVote.withdraw"
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (flip) "Flip this switch?" else "Withdraw this flip?") },
        text = { Text(emergencySwitchVoteEffect(flip, title), modifier = Modifier.testTag("$tag.effect")) },
        confirmButton = {
            TextButton(onClick = onConfirm, modifier = Modifier.testTag("$tag.confirm")) {
                Text(if (flip) "Flip" else "Withdraw", color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, modifier = Modifier.testTag("$tag.cancel")) { Text("Cancel") }
        },
    )
}

@Composable
private fun Caption(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

@Composable
private fun ErrorLine(text: String, tag: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.error,
        modifier = Modifier.testTag(tag),
    )
}
