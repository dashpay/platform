package org.dashfoundation.example.ui.funding

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Checkbox
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestinationFunding
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController.Phase
import org.dashfoundation.example.services.assetlock.FundingPurpose
import org.dashfoundation.example.services.assetlock.RefundNotStartedException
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

/** Whether the payment a lock recorded can still be made, as far as the wallet was asked. */
internal sealed interface PaymentCheck {
    data object Checking : PaymentCheck

    data object Payable : PaymentCheck

    /** The network no longer credits an address of the payment. */
    data object Unpayable : PaymentCheck

    /** The question was not answered; the form offers a retry. */
    data class Failed(val message: String) : PaymentCheck
}

/**
 * Ask with [isUnpayable] (the wallet's `externalFundingIsUnpayable`) whether
 * the payment of the lock at [outPointHex] can still be made. A question that
 * fails is [PaymentCheck.Failed], never an answer. Cancellation propagates.
 */
internal suspend fun checkRecordedPayment(
    outPointHex: String,
    isUnpayable: suspend (txid: ByteArray, vout: Int) -> Boolean,
): PaymentCheck {
    val (txid, vout) = parseOutPoint(outPointHex)
        ?: return PaymentCheck.Failed("could not parse the asset lock outpoint $outPointHex")
    return try {
        if (isUnpayable(txid, vout)) PaymentCheck.Unpayable else PaymentCheck.Payable
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        PaymentCheck.Failed(e.message ?: e.javaClass.simpleName)
    }
}

/**
 * Whether the form offers to take the payment back instead of completing it:
 * once its payees are on screen, the lock is not used up and the wallet said
 * the payment can no longer be made. Without an answer the payment stays: an
 * impossible one will be refused.
 *
 * A failed refund of this session ([purpose], [phase]) stays offered without
 * an answer too: when it went through but could not be stored, the check only
 * reports a used lock, and running the refund again is what stores it.
 */
internal fun offersRefund(
    lock: AssetLockEntity?,
    payees: RecordedPayeesLoad,
    check: PaymentCheck,
    purpose: FundingPurpose? = null,
    phase: Phase? = null,
): Boolean {
    if (lock?.paysRecordedRecipients != true || !lock.isVisibleAsResumable) return false
    if (payees !is RecordedPayeesLoad.Loaded) return false
    return when (check) {
        PaymentCheck.Unpayable -> true
        PaymentCheck.Payable -> false
        PaymentCheck.Checking, is PaymentCheck.Failed ->
            purpose == FundingPurpose.Refund && phase is Phase.Failed
    }
}

/**
 * The user's confirmation that [payees] will not be paid from the lock at
 * [outPointHex]. It holds the payees they saw, and the refund sends these.
 */
internal data class RefundConfirmation(
    val outPointHex: String,
    val payees: List<PlatformAddressDestinationFunding>,
) {
    /** Whether it was given for this lock and for the payees on screen now. */
    fun covers(outPointHex: String?, payees: RecordedPayeesLoad): Boolean =
        this.outPointHex == outPointHex && RecordedPayeesLoad.Loaded(this.payees) == payees
}

/**
 * Whether the refund the form offers ([offersRefund]) may start: confirmed for
 * this lock and these payees, and no attempt of this session, [phase], is
 * running or done.
 */
internal fun canSubmitRefund(
    lock: AssetLockEntity?,
    payees: RecordedPayeesLoad,
    confirmation: RefundConfirmation?,
    phase: Phase?,
): Boolean = confirmation?.covers(lock?.outPointHex, payees) == true &&
    phase?.permitsSubmit(resuming = null, FundingPurpose.Refund) != false

/**
 * Take the payment back with [refund], given exactly the payees the user
 * confirmed. The refund goes to an unused post-quantum address, so the ones
 * the wallet is missing ([missingAddresses]) are derived first.
 *
 * A failure there does not stop the refund: the wallet may still hold an
 * unused address, and a refund that went through but was not stored needs
 * none to be stored now. Only when the refund then sent nothing is that
 * failure the reason, as a [RefundNotStartedException].
 */
internal suspend fun refundConfirmedPayment(
    confirmation: RefundConfirmation,
    missingAddresses: suspend () -> Long,
    deriveAddresses: suspend () -> Unit,
    refund: suspend (List<PlatformAddressDestinationFunding>) -> Unit,
) {
    val unprepared = try {
        if (missingAddresses() > 0) deriveAddresses()
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        e
    }
    try {
        refund(confirmation.payees)
    } catch (e: DashSdkError) {
        val sentNothing = e.delivery == PaymentDelivery.NOT_SENT || e.delivery == PaymentDelivery.LOCK_HELD
        if (unprepared == null || !sentNothing) throw e
        throw RefundNotStartedException(
            "Could not get a post-quantum address of this wallet ready: ${PaymentFailure.of(unprepared).detail}",
            unprepared,
        )
    }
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

/** What the form says above the payees of [lock]. */
internal fun payeesIntro(lock: AssetLockEntity?, offersRefund: Boolean): String = when {
    lock?.isRefunded == true -> "This lock was built to pay someone else. None of these payees was paid."
    offersRefund ->
        "This lock was built to pay someone else. None of these payees will be paid if you take the money back."
    else -> "This lock was built to pay someone else. Completing it pays exactly these recipients."
}

/** The payees a lock recorded, under [intro] ([payeesIntro]). */
@Composable
internal fun RecordedPayeesSection(
    load: RecordedPayeesLoad,
    intro: String,
    network: Network,
    onRetry: () -> Unit,
) {
    FormSection(title = "Recorded Payees") {
        when (load) {
            RecordedPayeesLoad.WaitingForWallet -> Note("Waiting for the wallet to load…", "waiting")
            RecordedPayeesLoad.Loading -> Note("Loading the recipients this asset lock recorded…", "loading")
            is RecordedPayeesLoad.Loaded -> {
                Note(intro, "loaded")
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

/**
 * Why the button is off while an earlier attempt, [purpose] at [phase], holds
 * the lock, and where that attempt is.
 */
internal fun heldText(purpose: FundingPurpose?, phase: Phase?): String = when {
    purpose != FundingPurpose.Refund ->
        "This payment was already started here. It may have gone through, so it is not sent again. " +
            "Open it under Pending Platform Top Ups to see where it stands."
    phase is Phase.Completed -> "The money of this payment was returned to this wallet."
    phase is Phase.InFlight ->
        "The money of this payment is being returned to this wallet. Open it under Pending Platform " +
            "Top Ups to see where it stands."
    else ->
        "Taking this payment back was tried here and did not finish, so the payment is not sent. Open it " +
            "under Pending Platform Top Ups to try again."
}

@Composable
internal fun CompletionHeldNote(purpose: FundingPurpose?, phase: Phase?) =
    Note(heldText(purpose, phase), "held")

/** The form could not learn whether the payment can still be made. */
@Composable
internal fun PaymentCheckFailedSection(message: String, onRetry: () -> Unit) {
    FormSection(title = "Payment Check") {
        Text(
            "Could not check whether this payment can still be made: $message",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("fundFromAssetLock.check.failed"),
        )
        TextButton(
            onClick = onRetry,
            modifier = Modifier.testTag("fundFromAssetLock.check.retry"),
        ) { Text("Retry") }
    }
}

/**
 * The payment can no longer be made: why, what taking it back does, how an
 * earlier attempt to do so ended ([lastFailure]), and the confirmation the
 * refund needs.
 */
@Composable
internal fun RefundSection(
    lastFailure: String?,
    confirmed: Boolean,
    enabled: Boolean,
    onConfirmedChange: (Boolean) -> Unit,
) {
    FormSection(title = "Payment No Longer Possible") {
        Text(
            "The network no longer credits an address of this payment, so it can no longer be made. You can " +
                "take the money back: the whole lock, less the network fee, is credited to this wallet and " +
                "the payees above get nothing. If they were already paid, nothing is returned.",
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.testTag("fundFromAssetLock.refund.explanation"),
        )
        lastFailure?.let {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("fundFromAssetLock.refund.failed"),
            )
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Checkbox(
                checked = confirmed,
                onCheckedChange = onConfirmedChange,
                enabled = enabled,
                modifier = Modifier.testTag("fundFromAssetLock.refund.confirm"),
            )
            Text("I understand that these payees will not be paid", style = MaterialTheme.typography.bodyMedium)
        }
    }
}

@Composable
private fun Note(text: String, tag: String, isError: Boolean = false) = Text(
    text,
    style = MaterialTheme.typography.bodySmall,
    color = if (isError) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
    modifier = Modifier.testTag("fundFromAssetLock.payees.$tag"),
)
