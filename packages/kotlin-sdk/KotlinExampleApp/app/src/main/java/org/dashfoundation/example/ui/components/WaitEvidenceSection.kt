package org.dashfoundation.example.ui.components

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.example.util.formatDate
import java.util.Date

// The evidence a typed write hands back beside its result (SYS-19). Rust
// verified the proofs and the receipt; this only words what it established.

/** One line of the evidence; [testTag] is its name on the screen. */
internal data class WaitEvidenceRow(val label: String, val value: String, val testTag: String)

internal fun waitEvidenceRows(evidence: WaitEvidence): List<WaitEvidenceRow> = buildList {
    add(WaitEvidenceRow("Guarantee", guaranteeText(evidence.guarantee), "waitEvidence.guarantee"))
    add(
        WaitEvidenceRow(
            "Execution proved", if (evidence.executionProved) "Yes" else "No", "waitEvidence.executionProved",
        ),
    )
    val metadata = evidence.metadata
    add(
        WaitEvidenceRow(
            "Block",
            "${metadata.height}, ${formatDate(Date(metadata.timeMs.toLong()))}, protocol version " +
                "${metadata.protocolVersion}",
            "waitEvidence.block",
        ),
    )
    add(
        WaitEvidenceRow(
            "Receipt",
            evidence.receipt?.let { "Code ${it.code}, gas ${it.gasUsed}, block ${it.blockHeight}" } ?: "None",
            "waitEvidence.receipt",
        ),
    )
    evidence.ownerBalance?.let {
        add(WaitEvidenceRow("Owner's balance (credits)", "$it", "waitEvidence.ownerBalance"))
    }
    add(WaitEvidenceRow("State before the block", stateBeforeText(evidence.stateBeforeBlock), "waitEvidence.stateBefore"))
}

private fun guaranteeText(guarantee: ProofGuarantee): String = when (guarantee) {
    ProofGuarantee.ExecutionProved -> "The proof shows the execution"
    ProofGuarantee.AffectedState -> "The proof shows the affected state, not the execution"
    is ProofGuarantee.Other -> "Unknown to this app (tag ${guarantee.tag})"
}

private fun stateBeforeText(state: StateBeforeBlockVerification): String = when (state) {
    StateBeforeBlockVerification.NotInResponse -> "Not proved by the node"
    StateBeforeBlockVerification.NotReadable -> "Proved in a form this build cannot read"
    is StateBeforeBlockVerification.Verified ->
        "Block ${state.state.metadata.height}: " +
            (state.state.items.flatMap { it.entries } + state.state.batchEntries).joinToString("; ") {
                "${it.key}: ${it.state}"
            }
    is StateBeforeBlockVerification.VerifiedBalanceTransfer ->
        "Block ${state.metadata.height}: sender ${state.sender.balance ?: "no balance"}, " +
            "recipient ${state.recipient.balance ?: "no balance"} credits"
    is StateBeforeBlockVerification.VerifiedIdentity ->
        "Block ${state.metadata.height}: ${state.identity.balance ?: "no balance"} credits"
    is StateBeforeBlockVerification.VerifiedEntries ->
        "Block ${state.metadata.height}: " + state.entries.joinToString("; ") { "${it.key}: ${it.state}" }
    is StateBeforeBlockVerification.Other -> "Unknown to this app (tag ${state.tag})"
}

/** Why there is no evidence to show, or null when there is. None of the reasons means that the write failed. */
internal fun waitEvidenceUnavailableText(result: WaitEvidenceResult): String? = when (result) {
    is WaitEvidenceResult.Available -> null
    WalletWriteEvidenceResult.NotWritten ->
        "The write went through, but the call handed back no evidence of its wait."
    is WalletWriteEvidenceResult.Unreadable ->
        "The write went through, but this app cannot read the evidence of its wait: ${result.reason}"
}

/** The evidence of the last write's wait. Shown only for a write Platform accepted. */
@Composable
internal fun WaitEvidenceSection(result: WaitEvidenceResult) {
    FormSection(title = "Evidence of the Last Write", modifier = Modifier.testTag("waitEvidence.section")) {
        waitEvidenceUnavailableText(result)?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag("waitEvidence.unavailable"),
            )
        }
        (result as? WaitEvidenceResult.Available)?.let { available ->
            waitEvidenceRows(available.evidence).forEach {
                LabeledContent(it.label, it.value, modifier = Modifier.testTag(it.testTag))
            }
        }
    }
}
