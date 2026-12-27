package org.dashfoundation.example.ui.funding

import androidx.compose.foundation.clickable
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
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.AddressFundProgress
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController.Phase
import org.dashfoundation.example.services.assetlock.FundingPurpose
import org.dashfoundation.example.ui.components.BackArrow
import org.dashfoundation.example.ui.components.ReleasePaymentHoldButton
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * Compact pending-address-funding row — port of
 * `PendingPlatformFundFromAssetLockRow` in
 * `PendingPlatformFundFromAssetLocksList.swift`. Icon + phase label + slot
 * fingerprint; tapping opens [AddressFundProgressScreen].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PendingAssetLockRow(
    controller: AddressFundFromAssetLockController,
    navController: NavHostController,
) {
    val phase by controller.phase.collectAsStateWithLifecycle()
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .testTag("pendingAssetLock.row.${controller.slotRowId}")
            .clickable {
                navController.navigate(
                    controller.recordedLockOutPointHex?.let { outPointHex ->
                        AddressFundProgress(
                            controller.walletId.toHex(),
                            recordedLockOutPointHex = outPointHex,
                            isRefund = controller.purpose == FundingPurpose.Refund,
                        )
                    } ?: AddressFundProgress(
                        controller.walletId.toHex(),
                        controller.platformAccountIndex ?: 0,
                        controller.recipientHash?.toHex().orEmpty(),
                    ),
                )
            },
    ) {
        ListItem(
            leadingContent = { PhaseIcon(phase) },
            headlineContent = {
                Text(
                    when (controller.purpose) {
                        FundingPurpose.ExternalPayment -> "Payment to someone else"
                        FundingPurpose.Refund -> "Refund to this wallet"
                        FundingPurpose.OwnAddress -> "Platform Account #${controller.platformAccountIndex}"
                    },
                )
            },
            supportingContent = {
                val target = controller.recordedLockOutPointHex?.let { "Asset Lock ${it.take(8)}…" }
                    ?: "→ ${controller.recipientHash?.toHex()?.take(12)}…"
                Text("$target · ${phaseLabel(phase, controller.purpose)}")
            },
        )
    }
}

/**
 * The pending-address-fundings section — the header + rows the
 * IdentitiesHome list embeds. Port of
 * `PendingPlatformFundFromAssetLocksList.swift`: merges two row sources —
 * (1) [controllers], the live in-flight fundings from the coordinator, and
 * (2) [resumableLocks], DB-backed orphan `AssetLockEntity` rows recovered
 * after a crash between asset-lock broadcast and ST submission.
 *
 * The orphan half covers BOTH top-up funding types — `4`
 * (AssetLockAddressTopUp) and `5` (AssetLockShieldedAddressTopUp) — because
 * neither has any other recovery home: the identity screens admit only
 * funding types `0..2`. Each row's Resume is routed by funding type through
 * [resumeRouteFor]; a shielded lock has to reach the shielded resume FFI,
 * not the platform-address one, so surfacing the row without routing it
 * would only move the dead end one tap later.
 *
 * Anti-double-consume gate: if ANY controller is [Phase.InFlight]
 * ([hasActiveFunding]), Resume is suppressed on every orphan row — the
 * in-flight funding might be driving one of these very outpoints (the
 * controller doesn't expose the outpoint it's consuming), so offering Resume
 * would risk a second consume on the same lock. ← Swift's `hasActiveFunding`
 * rationale.
 */
@Composable
fun PendingAssetLocksList(
    controllers: List<AddressFundFromAssetLockController>,
    navController: NavHostController,
    resumableLocks: List<Pair<String, AssetLockEntity>> = emptyList(),
    hasActiveFundingFor: (walletIdHex: String) -> Boolean = { false },
) {
    if (controllers.isEmpty() && resumableLocks.isEmpty()) return
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            "PENDING PLATFORM TOP UPS",
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        controllers.forEach { PendingAssetLockRow(it, navController) }
        resumableLocks.forEach { (walletIdHex, lock) ->
            // Fail closed: a funding type with no resume flow on this
            // surface keeps the non-interactive indicator rather than
            // dispatching to a screen that would submit the wrong
            // transition for it.
            val route = resumeRouteFor(walletIdHex, lock)
            ResumablePlatformFundFromAssetLockRow(
                lock = lock,
                hasActiveFunding = hasActiveFundingFor(walletIdHex) || route == null,
                onResume = { route?.let { navController.navigate(it) } },
            )
        }
    }
}

/**
 * Single orphaned-asset-lock row — port of
 * `ResumablePlatformFundFromAssetLockRow` in
 * `PendingPlatformFundFromAssetLocksList.swift`. Shows the outpoint summary
 * (short txid, amount, status) plus a Resume button that opens
 * [FundFromAssetLockScreen] in resume mode. When [hasActiveFunding] the
 * Resume affordance is replaced by a non-interactive "Waiting for
 * InstantSend / ChainLock…" indicator (double-consume guard, at ANY status).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ResumablePlatformFundFromAssetLockRow(
    lock: AssetLockEntity,
    hasActiveFunding: Boolean,
    onResume: () -> Unit,
) {
    Card(
        modifier = Modifier
            .fillMaxWidth()
            .testTag("resumableAssetLock.row.${lock.outPointHex}"),
    ) {
        ListItem(
            headlineContent = { Text("Asset Lock ${lock.shortOutPointDisplay}") },
            supportingContent = {
                Column {
                    Text("${lock.amountDuffs} duffs · ${lock.statusLabel}")
                    lock.payeeLabel?.let {
                        Text(it, modifier = Modifier.testTag("resumableAssetLock.payee.${lock.outPointHex}"))
                    }
                }
            },
            trailingContent = {
                if (hasActiveFunding) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                        )
                        Text(
                            "Waiting…",
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                } else {
                    Button(
                        onClick = onResume,
                        modifier = Modifier.testTag("resumableAssetLock.resume.${lock.outPointHex}"),
                    ) {
                        Icon(
                            Icons.Default.Refresh,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                        Text("Resume")
                    }
                }
            },
        )
    }
}

/**
 * Live address-funding progress for a slot — port of
 * `AddressFundFromAssetLockProgressView.swift`. Resolves its controller
 * from the coordinator so it is dismissal-safe; renders a phase-driven
 * stepper + terminal banner. The IS/CL elapsed-time sub-steps that the
 * Swift view reads from the asset-lock rows collapse to a single "proving"
 * step here (the funding FFI isn't bridged, so no lock rows are produced).
 *
 * A payment to someone else ([AddressFundProgress.recordedLockOutPointHex])
 * is never called a top-up here: it credits its recorded recipients. Nor is
 * taking it back called a payment: they get nothing.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AddressFundProgressScreen(route: AddressFundProgress, navController: NavHostController) {
    val container = LocalAppContainer.current
    val coordinator = container.addressFundCoordinator
    val walletId = route.walletIdHex.hexToBytes()
    val recipientHash = route.recipientHashHex.hexToBytes()
    val recordedLock = route.recordedLockOutPointHex.takeIf { it.isNotEmpty() }
    val controller = if (recordedLock != null) {
        coordinator.recordedPayment(walletId, recordedLock)
    } else {
        coordinator.controller(walletId, route.platformAccountIndex, recipientHash)
    }
    val purpose = controller?.purpose ?: when {
        recordedLock == null -> FundingPurpose.OwnAddress
        route.isRefund -> FundingPurpose.Refund
        else -> FundingPurpose.ExternalPayment
    }
    val title = when (purpose) {
        FundingPurpose.ExternalPayment -> "External Payment"
        FundingPurpose.Refund -> "Refund"
        FundingPurpose.OwnAddress -> "Platform Top Up"
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(title) },
                navigationIcon = { BackArrow(navController) },
            )
        },
    ) { padding ->
        if (controller == null) {
            Column(
                modifier = Modifier.fillMaxSize().padding(padding).padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(
                    when (purpose) {
                        FundingPurpose.ExternalPayment -> "Payment not running"
                        FundingPurpose.Refund -> "Refund not running"
                        FundingPurpose.OwnAddress -> "Funding finished"
                    },
                    style = MaterialTheme.typography.titleMedium,
                )
                Text(
                    // Gone after a restart too, so this proves no outcome.
                    when (purpose) {
                        FundingPurpose.ExternalPayment ->
                            "If it did not complete, it is still listed under Pending Platform Top Ups. " +
                                "Complete it there; do not send a new payment."
                        FundingPurpose.Refund ->
                            "If the money was not returned, the asset lock is still listed under Pending " +
                                "Platform Top Ups. Resume it there to try again."
                        FundingPurpose.OwnAddress -> "This funding is no longer tracked."
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            return@Scaffold
        }

        val phase by controller.phase.collectAsStateWithLifecycle()
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Steps.forEach { step -> StepRow(step, phase, purpose) }

            when (val p = phase) {
                is Phase.Completed -> Text(
                    completedText(p, purpose),
                    style = MaterialTheme.typography.titleMedium,
                    modifier = Modifier.testTag("addressFundProgress.completed"),
                )
                is Phase.Failed -> {
                    Text(
                        p.message,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.testTag("addressFundProgress.failed"),
                    )
                    // A hold without a lock to resume is released only once
                    // the user confirmed the original payment in the history;
                    // a held lock stays on the resume path (← Swift), and a
                    // refund simply runs again.
                    if (purpose == FundingPurpose.Refund) {
                        RefundFailedActions(
                            isDismissible = controller.isRefundDismissible,
                            onRetry = { coordinator.retryRefund(controller) },
                            onDismiss = { if (coordinator.dismissRefund(controller)) navController.popBackStack() },
                        )
                    } else {
                        ReleasePaymentHoldButton(p.failure, testTagPrefix = "addressFundProgress") {
                            if (recordedLock != null) {
                                coordinator.releaseRecordedPayment(walletId, recordedLock)
                            } else {
                                coordinator.release(walletId, route.platformAccountIndex, recipientHash)
                            }
                            navController.popBackStack()
                        }
                    }
                }
                else -> Unit
            }
        }
    }
}

/**
 * What the user can do after a failed refund: run it again, always, and clear
 * the entry when no attempt may have gone through. ← Swift `refundFailedSection`.
 */
@Composable
internal fun RefundFailedActions(isDismissible: Boolean, onRetry: () -> Unit, onDismiss: () -> Unit) {
    Button(
        onClick = onRetry,
        modifier = Modifier.fillMaxWidth().testTag("addressFundProgress.refund.retry"),
    ) { Text("Try Again") }
    if (isDismissible) {
        OutlinedButton(
            onClick = onDismiss,
            modifier = Modifier.fillMaxWidth().testTag("addressFundProgress.refund.dismiss"),
        ) { Text("Dismiss") }
        Text(
            "Dismiss clears this entry only. The asset lock stays listed under Pending Platform Top Ups " +
                "while it may still hold the money.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

private enum class Step(val label: String) {
    Building("Building asset-lock transaction"),
    Proving("Waiting for InstantSend / ChainLock proof"),
    Funding("Funding platform address"),
}

private val Steps = Step.entries

private fun reachedStep(phase: Phase): Int = when (phase) {
    is Phase.Idle -> 0
    is Phase.InFlight -> 2 // in flight covers building → funding
    is Phase.Completed -> 3
    is Phase.Failed -> 2
}

/**
 * What a completed funding says: the picked address's balance when the result
 * established it, only that the payment is done for one to someone else, and
 * that the money came back for a refund.
 */
internal fun completedText(phase: Phase.Completed, purpose: FundingPurpose): String = when {
    purpose == FundingPurpose.ExternalPayment -> "Payment completed"
    purpose == FundingPurpose.Refund -> "The money was returned to this wallet"
    phase.newBalance == null -> "Address funded"
    else -> "Address funded — ${phase.newBalance} credits"
}

@Composable
private fun StepRow(step: Step, phase: Phase, purpose: FundingPurpose) {
    val reached = reachedStep(phase)
    val index = step.ordinal
    androidx.compose.foundation.layout.Row(
        modifier = Modifier.fillMaxWidth().testTag("addressFundProgress.step.${step.name}"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        when {
            phase is Phase.Failed && index == reached ->
                Icon(Icons.Default.Warning, null, tint = MaterialTheme.colorScheme.error, modifier = Modifier.size(20.dp))
            index < reached ->
                Icon(Icons.Default.CheckCircle, null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(20.dp))
            index == reached && phase !is Phase.Completed ->
                CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
            else ->
                Icon(Icons.Default.CheckCircle, null, tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(20.dp))
        }
        val label = when {
            step != Step.Funding || purpose == FundingPurpose.OwnAddress -> step.label
            purpose == FundingPurpose.Refund -> "Returning the money to this wallet"
            else -> "Paying the recorded recipients"
        }
        Text(label, style = MaterialTheme.typography.bodyMedium)
    }
}

@Composable
private fun PhaseIcon(phase: Phase) {
    when (phase) {
        is Phase.Completed -> Icon(Icons.Default.CheckCircle, null, tint = MaterialTheme.colorScheme.primary)
        is Phase.Failed -> Icon(Icons.Default.Warning, null, tint = MaterialTheme.colorScheme.error)
        else -> CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
    }
}

internal fun phaseLabel(phase: Phase, purpose: FundingPurpose): String = when (phase) {
    is Phase.Idle -> "Queued"
    is Phase.InFlight -> "In flight"
    is Phase.Completed -> when (purpose) {
        FundingPurpose.ExternalPayment -> "Completed"
        FundingPurpose.Refund -> "Returned"
        FundingPurpose.OwnAddress -> "Funded"
    }
    is Phase.Failed -> phase.title
}
