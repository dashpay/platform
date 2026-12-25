package org.dashfoundation.example.ui.funding

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.toHex

/**
 * Where the read of the payees an external asset lock recorded stands, kept
 * apart so a failed read is shown neither as a lock without recipients nor as
 * a load that never ends. The payment can be completed only in [Loaded].
 * ← Swift `RecordedPayeesLoad`.
 */
internal sealed interface RecordedPayeesLoad {
    /** The wallet is not loaded in the manager yet; the read starts when it is. */
    data object WaitingForWallet : RecordedPayeesLoad

    data object Loading : RecordedPayeesLoad

    data class Loaded(val payees: List<PlatformAddressDestinationFunding>) : RecordedPayeesLoad

    /** The read succeeded and the lock records no recipients, or is not tracked. */
    data object NotFound : RecordedPayeesLoad

    /** The read failed; the form offers a retry. */
    data class Failed(val message: String) : RecordedPayeesLoad
}

/**
 * Read the payees the lock at [outPointHex] recorded with [read] (the
 * wallet's `assetLockPlatformAddressRecipients`), or
 * [RecordedPayeesLoad.WaitingForWallet] while [read] is null because the
 * wallet is not loaded. An outpoint that does not parse and a read that throws
 * are [RecordedPayeesLoad.Failed]; a read that finds none is
 * [RecordedPayeesLoad.NotFound]. Cancellation propagates.
 */
internal suspend fun readRecordedPayees(
    outPointHex: String,
    read: (suspend (txid: ByteArray, vout: Int) -> List<PlatformAddressDestinationFunding>?)?,
): RecordedPayeesLoad {
    if (read == null) return RecordedPayeesLoad.WaitingForWallet
    val (txid, vout) = parseOutPoint(outPointHex)
        ?: return RecordedPayeesLoad.Failed("could not parse the asset lock outpoint $outPointHex")
    val payees = try {
        read(txid, vout)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        return RecordedPayeesLoad.Failed(e.message ?: e.javaClass.simpleName)
    }
    return if (payees.isNullOrEmpty()) RecordedPayeesLoad.NotFound else RecordedPayeesLoad.Loaded(payees)
}

/**
 * Whether the funding form may submit. Completing a payment to someone else
 * needs its recorded payees on screen, a lock that is not used up, and that
 * the phase of an earlier attempt in this session, [recordedPhase], permits
 * the resume: one whose outcome is unknown does not. No address of this wallet
 * is picked for it.
 * Crediting a lock to this wallet needs
 * [hasOwnAddress] and [allowsOwnedResume]; a fresh funding [hasOwnAddress] and
 * a positive [amountDuffs].
 */
internal fun canSubmitFunding(
    isResume: Boolean,
    lock: AssetLockEntity?,
    payees: RecordedPayeesLoad,
    confirmedOutPointHex: String?,
    hasOwnAddress: Boolean,
    amountDuffs: Long?,
    recordedPhase: AddressFundFromAssetLockController.Phase? = null,
): Boolean = when {
    !isResume -> hasOwnAddress && amountDuffs != null && amountDuffs > 0
    lock == null -> false
    lock.paysRecordedRecipients ->
        payees is RecordedPayeesLoad.Loaded &&
            lock.isVisibleAsResumable &&
            permitsCompletion(lock.outPointHex, recordedPhase)
    else -> hasOwnAddress && lock.allowsOwnedResume(confirmedOutPointHex)
}

/**
 * The whole address of [payee], as the text its owner would give out: a
 * prefix cannot be compared with the payment request. Rust writes the text
 * ([render]); its full storage bytes in hex when Rust reads no address in
 * them. JVM tests, which do not load the native library, pass their own.
 * ← Swift `PlatformRecipientInput.displayAddress`.
 */
internal fun payeeAddress(
    payee: PlatformAddressDestinationFunding,
    network: Network,
    render: (ByteArray, Network) -> String? = ::platformAddressText,
): String = payee.destination.storageBytes.let { storage ->
    runCatching { render(storage, network) }.getOrNull() ?: storage.toHex()
}

private fun platformAddressText(storage: ByteArray, network: Network): String? =
    DashPayPaymentAddresses.string(DashPayPaymentAddressKind.PLATFORM, storage, network)

/** Whether [phase], of an earlier attempt to complete the payment of a lock, lets it run again. */
internal fun permitsCompletion(
    outPointHex: String?,
    phase: AddressFundFromAssetLockController.Phase?,
): Boolean {
    if (phase == null) return true
    val (txid, vout) = outPointHex?.let(::parseOutPoint) ?: return false
    return phase.permitsSubmit(PaymentFailure.outPoint(txid, vout))
}

/** What [payee] receives: its exact credits, or the remainder, which is this wallet's change. */
internal fun payeeAmount(payee: PlatformAddressDestinationFunding): String =
    payee.credits?.let { "$it credits (≈ ${formatCredits(it)})" } ?: "Remainder (this wallet)"

/** The payees a lock recorded, which completing it pays exactly. */
@Composable
internal fun RecordedPayeesSection(load: RecordedPayeesLoad, network: Network, onRetry: () -> Unit) {
    FormSection(title = "Recorded Payees") {
        when (load) {
            RecordedPayeesLoad.WaitingForWallet -> Note("Waiting for the wallet to load…", "waiting")
            RecordedPayeesLoad.Loading -> Note("Loading the recipients this asset lock recorded…", "loading")
            is RecordedPayeesLoad.Loaded -> {
                Note(
                    "This lock was built to pay someone else. Completing it pays exactly these recipients.",
                    "loaded",
                )
                load.payees.forEachIndexed { index, payee ->
                    SelectionContainer {
                        Column(Modifier.testTag("fundFromAssetLock.payee.$index")) {
                            Text(
                                payeeAddress(payee, network),
                                style = MaterialTheme.typography.bodyMedium,
                                fontFamily = FontFamily.Monospace,
                            )
                            Text(
                                payeeAmount(payee),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
            RecordedPayeesLoad.NotFound -> Note(
                "This asset lock no longer records its recipients, so it cannot be completed here.",
                "notFound",
            )
            is RecordedPayeesLoad.Failed -> {
                Note("Could not read the recorded payees: ${load.message}", "failed", isError = true)
                TextButton(
                    onClick = onRetry,
                    modifier = Modifier.testTag("fundFromAssetLock.payees.retry"),
                ) { Text("Retry") }
            }
        }
    }
}

/** Why the button is off while an earlier attempt holds the payment, and where that attempt is. */
@Composable
internal fun CompletionHeldNote() = Note(
    "This payment was already started here. It may have gone through, so it is not sent again. " +
        "Open it under Pending Platform Top Ups to see where it stands.",
    "held",
)

@Composable
private fun Note(text: String, tag: String, isError: Boolean = false) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = if (isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.testTag("fundFromAssetLock.payees.$tag"),
)
