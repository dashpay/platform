package org.dashfoundation.example.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.UnfinishedAssetLock
import org.dashfoundation.dashsdk.wallet.acknowledgeUnfinishedAssetLock
import org.dashfoundation.dashsdk.wallet.refreshUnfinishedAssetLocks
import org.dashfoundation.dashsdk.wallet.unfinishedAssetLocks
import org.dashfoundation.example.services.assetlock.UnfinishedLockRefusal
import org.dashfoundation.example.services.assetlock.UnfinishedLockWarning

/** What a read of Rust's list gave: [locks], or null with the [error]. */
private class LockListRead(val locks: List<UnfinishedAssetLock>?, val error: String? = null)

/** Rust's list as the wallet holds it now. */
private suspend fun readLocks(wallet: ManagedPlatformWallet): LockListRead = try {
    LockListRead(wallet.unfinishedAssetLocks())
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    LockListRead(null, e.message ?: "unknown error")
}

/**
 * Asks Platform which of the locks were used since. Without an answer the
 * wallet's own state stands, as it does when Rust refuses a payment.
 */
private suspend fun refreshLocks(wallet: ManagedPlatformWallet) {
    try {
        wallet.refreshUnfinishedAssetLocks()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        // No answer, or the wallet was closed: the read after this says so.
    }
}

/**
 * The warning in place of a registration or top-up Rust refused beside
 * unfinished asset locks: each lock with its amount, status and outpoint, a
 * Resume for the ones a resume takes further (where the screen has one,
 * [onResume]), and the button that agrees to pay beside all of them
 * ([payAnywayLabel]), which is there whatever the locks can do. [onAgreed]
 * runs once Rust recorded the agreement for every lock. [onAgreeing] says when
 * that starts and ends, so a form can keep everything else still meanwhile.
 * ← Swift `UnfinishedLockWarningView` (`UnfinishedLockWarningView.swift`).
 */
@Composable
fun UnfinishedLockWarningSection(
    refusal: UnfinishedLockRefusal,
    wallet: ManagedPlatformWallet?,
    payAnywayLabel: String,
    guidance: String? = null,
    onResume: ((UnfinishedAssetLock) -> Unit)? = null,
    onAgreeing: (Boolean) -> Unit = {},
    onAgreed: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var read by remember(refusal, wallet) { mutableStateOf<LockListRead?>(null) }
    var reads by remember { mutableIntStateOf(0) }
    var isPaying by remember { mutableStateOf(false) }
    var payError by remember(refusal) { mutableStateOf<String?>(null) }

    // What the wallet holds at once, then what Platform says: the warning can
    // be opened long after the refusal.
    LaunchedEffect(refusal, wallet, reads) {
        if (wallet == null) {
            read = LockListRead(null, "the wallet is not loaded")
            return@LaunchedEffect
        }
        read = readLocks(wallet)
        refreshLocks(wallet)
        read = readLocks(wallet)
    }

    // Before the first read no lock has a row, which says nothing yet.
    val shown = read?.let { UnfinishedLockWarning.of(refusal, it.locks) }
    val finished = shown != null && UnfinishedLockWarning.allFinished(shown)

    FormSection(title = "Earlier payment") {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                refusal.title(finished),
                style = MaterialTheme.typography.titleSmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("unfinishedWarning.title"),
            )
            Text(
                UnfinishedLockRefusal.consequence(finished),
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.testTag("unfinishedWarning.consequence"),
            )
            shown?.forEach { LockWarning(it, resumeEnabled = !isPaying, onResume = onResume) }
            read?.error?.let {
                Text(
                    "The unfinished asset locks could not be read: $it",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                )
            }
            guidance?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.testTag("unfinishedWarning.guidance"),
                )
            }
            OutlinedButton(
                onClick = {
                    val agreeing = wallet ?: return@OutlinedButton
                    val shownAsFinished = shown.orEmpty().filter { it.saysFinished }.map { it.outPoint }.toSet()
                    isPaying = true
                    onAgreeing(true)
                    payError = null
                    scope.launch {
                        try {
                            // So that Rust stops at a lock used since the
                            // warning was read.
                            refreshLocks(agreeing)
                            UnfinishedLockRefusal.acknowledge(refusal.outPoints, shownAsFinished) {
                                agreeing.acknowledgeUnfinishedAssetLock(it)
                            }
                            // The SDK hands a recorded agreement back to a
                            // cancelled caller too: once the warning is gone,
                            // it starts nothing.
                            ensureActive()
                            onAgreed()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            payError = e.message ?: "unknown error"
                            // The wallet may have settled a lock since the last
                            // read. The next tap is about what the warning
                            // shows then.
                            reads++
                        } finally {
                            isPaying = false
                            onAgreeing(false)
                        }
                    }
                },
                // The user agrees to what the warning shows, so not before it does.
                enabled = wallet != null && shown != null && !isPaying,
                modifier = Modifier.fillMaxWidth().testTag("unfinishedWarning.payAnyway"),
            ) { Text(if (isPaying) "Checking the earlier payment…" else payAnywayLabel) }
            payError?.let {
                Text(
                    "No new payment was made: $it",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("unfinishedWarning.error"),
                )
            }
        }
    }
}

@Composable
private fun LockWarning(
    warning: UnfinishedLockWarning,
    resumeEnabled: Boolean,
    onResume: ((UnfinishedAssetLock) -> Unit)?,
) {
    val outPoint = warning.outPoint.outPointHex
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        warning.summary?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.testTag("unfinishedWarning.summary.$outPoint"),
            )
        }
        Text(
            outPoint,
            style = MaterialTheme.typography.labelSmall,
            fontFamily = FontFamily.Monospace,
            modifier = Modifier.testTag("unfinishedWarning.outPoint.$outPoint"),
        )
        Text(
            warning.explanation,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("unfinishedWarning.explanation.$outPoint"),
        )
        val lock = warning.lock
        if (onResume != null && lock != null && warning.canResume) {
            Button(
                onClick = { onResume(lock) },
                enabled = resumeEnabled,
                modifier = Modifier.fillMaxWidth().testTag("unfinishedWarning.resume.$outPoint"),
            ) { Text("Resume") }
        }
    }
}
