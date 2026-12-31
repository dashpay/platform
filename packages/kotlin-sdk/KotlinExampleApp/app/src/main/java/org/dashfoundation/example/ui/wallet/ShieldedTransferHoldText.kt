package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.UnresolvedShieldedTransfer
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.example.ui.shielded.formatCreditsExact
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.toHex
import java.text.DateFormat
import java.util.Date

/** Whether the wallet said that it refuses another shielded transfer: the rule is the wallet's, this reads its answer. */
internal val ShieldedTransferHold.isOn: Boolean get() = unreadable || transfers.isNotEmpty()

/**
 * The words for the hold a wallet puts on itself after a shielded transfer of
 * unknown outcome (`PlatformWalletManager.shieldedTransferHold`). Every value
 * worded here is the wallet's: which transfers hold it, what they pay and when
 * the hold ends are read from it, never worked out.
 */
internal object ShieldedTransferHoldText {

    const val TITLE = "Shielded transfer on hold"

    /** Under each transfer on a form that sends shielded transfers. */
    const val HELD_NOTE =
        "It may have gone through, or may still. The wallet holds itself until a shielded sync settles it: " +
            "meanwhile it sends no other shielded transfer, and no payment into the shielded pool for the " +
            "same recipient, unless that is this wallet itself. Check it in Shielded Activity."

    /** Under each transfer on a form that only pays into the pool, which has no release. */
    const val POOL_NOTICE =
        "It may have gone through, or may still. Until a shielded sync settles it, the wallet refuses a " +
            "new payment into the shielded pool for the same recipient. One to this wallet's own address goes " +
            "through, and so does the resume of an asset lock that was built for that recipient. It can be " +
            "released on the Send form."

    const val UNREADABLE =
        "A saved shielded spend of this wallet cannot be read, so what it pays is not known. No sync can " +
            "settle it: the wallet sends no shielded transfer, and no payment into the shielded pool for " +
            "another wallet, until it is released. A release covers what cannot be read now: a spend that " +
            "stops reading later holds the wallet again."

    const val RUNNING = "A shielded transfer from this wallet is being sent. Wait until it ended."

    const val SYNC_LABEL = "Sync the shielded balance now"

    const val RELEASE_LABEL = "Transfer checked: release"
    const val RELEASE_DIALOG_TITLE = "Release this transfer?"

    /** What the user accepts before a release. The same limits are stated on Rust's `release_shielded_transfer_hold`. */
    const val RELEASE_DIALOG_TEXT =
        "Sync the shielded balance first: a sync may settle this transfer with no risk. " +
            "A release cancels nothing. The transfer may have gone through, or may still, so a new payment " +
            "may pay twice."

    const val RELEASE_UNREADABLE_LABEL = "Release the spend that cannot be read"
    const val RELEASE_UNREADABLE_DIALOG_TITLE = "Release the spend that cannot be read?"

    /** As [RELEASE_DIALOG_TEXT], for a record that no sync can settle. */
    const val RELEASE_UNREADABLE_DIALOG_TEXT =
        "Sync the shielded balance first, and check the shielded history: a sync settles every transfer " +
            "that can be read. A release cancels nothing. The spend that cannot be read may have gone " +
            "through, or may still, so a new payment may pay twice."

    /** For a tap that came while another form's transfer ran or was not told yet. */
    const val NOT_STARTED =
        "Another shielded transfer from this wallet is running, or how it ended was not shown yet, so " +
            "nothing was sent."

    /**
     * What a payment into the pool that the wallet refused for the hold says
     * (native code 133), before anything is built or sent. The wallet refuses
     * such a payment for the recipient of an open transfer, and for anyone but
     * itself where it cannot read that recipient or a saved spend, so this
     * does not say that the earlier transfer paid this recipient.
     */
    const val POOL_PAYMENT_REFUSED =
        "An earlier shielded transfer from this wallet is not settled, so this payment was not sent. Until " +
            "a shielded sync settles that transfer or you release it, the wallet sends no payment into the " +
            "shielded pool for its recipient, unless that is this wallet itself, and where it cannot read " +
            "the recipient, or a saved spend of its own, none for anyone but itself. A spend that cannot be " +
            "read ends only by its release. The Send form shows what holds the wallet."

    /** Migration: the record of an earlier version of the app, while the wallet's own hold is not read. */
    const val EARLIER_VERSION_RECORD =
        "An earlier version of this app recorded a shielded transfer of this wallet that may have been " +
            "sent. Shielded transfers stay off until the wallet's own hold is read."

    /** Migration: the records of an earlier version are being read, which is why Send is off. */
    const val EARLIER_VERSION_READING =
        "Reading whether an earlier version of this app left a shielded transfer of this wallet on hold. " +
            "Shielded transfers stay off until that is read."

    /** Migration: the records of an earlier version could not be read, with [failure]. */
    fun earlierVersionNotRead(failure: String): String =
        "The app could not read whether an earlier version of it left a shielded transfer on hold, so it " +
            "sends none now. $failure"

    /** Why the wallet's hold is not known, with [failure]. The wallet refuses all the same. */
    fun notRead(failure: String): String =
        "What holds this wallet's shielded transfers could not be read: $failure. If an earlier one is " +
            "not settled, the wallet refuses the next."

    /** "1.5 DASH to tdash1…", with what the wallet could not read said so. */
    fun title(transfer: UnresolvedShieldedTransfer, network: Network): String {
        val recipient = transfer.recipient?.let { DashAddress.encodeOrchard(it, network) ?: it.toHex() }
        val amount = transfer.amount?.let(::formatCreditsExact)
        return when {
            amount != null && recipient != null -> "$amount to $recipient"
            amount != null -> "$amount to a recipient the wallet cannot read"
            recipient != null -> "An amount the wallet cannot read, to $recipient"
            else -> "An amount and a recipient the wallet cannot read"
        }
    }

    /**
     * When it was started, its fee and whether a shielded sync tried to send it again, as far as
     * the wallet knows them. `rebroadcasts` is not a number of sends: the wallet's counter can
     * jump to its whole allowance in one claim, and the wallet saves a claim before the send, so
     * an interrupted sync may not have sent it. Only that it is above zero is said.
     */
    fun details(transfer: UnresolvedShieldedTransfer): String = listOfNotNull(
        transfer.startedAtMs?.let {
            "Started " +
                DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(it.toLong())) + "."
        },
        transfer.fee?.let { "Fee ${formatCreditsExact(it)}." },
        "A shielded sync has tried to send it again.".takeIf { transfer.rebroadcasts > 0u },
    ).joinToString(" ")

    /**
     * The paragraph the Delete Wallet confirmation adds for [hold], the
     * wallet's answer read at the tap, and for a transfer this session is
     * sending ([isRunning]); null where nothing holds. The wallet keeps the
     * record of an open transfer through its deletion, and that of a saved
     * spend that does not read back until the user releases it, so both are
     * said. A null [hold] could not be read: not read is not none, so the
     * warning stays.
     * ← the shielded transfer paragraph of Swift `WalletDetailView.deleteWalletMessage`.
     */
    fun deleteWalletParagraph(hold: ShieldedTransferHold?, isRunning: Boolean = false): String? {
        val open = (hold?.transfers?.size ?: 0).coerceAtLeast(if (isRunning) 1 else 0)
        val unreadable = hold?.unreadable == true
        if (open == 0 && !unreadable) {
            if (hold != null) return null
            return "Whether a shielded transfer of this wallet is not settled could not be read. One that is " +
                "not may already have gone through or may still do so. Deleting the wallet does not " +
                "cancel it, and the wallet stays held by it if you add it again."
        }
        val subject = when {
            open == 0 -> "A saved shielded spend of this wallet cannot be read, so what it pays is not known. It"
            open == 1 -> "A shielded transfer of this wallet"
            else -> "$open shielded transfers of this wallet"
        } + if (open > 0 && unreadable) ", and a saved shielded spend that cannot be read," else ""
        val ends = when {
            open == 0 -> "until you release it"
            unreadable -> "until a shielded sync settles the transfer or you release it, and until you " +
                "release the spend that cannot be read"
            else -> "until a shielded sync settles this or you release it"
        }
        return "$subject may already have gone through or may still do so. Deleting the wallet does not " +
            "cancel anything, and the wallet stays held if you add it again: it sends no other " +
            "shielded transfer $ends."
    }

    /**
     * The failure of a payment into the shielded pool that threw [error]:
     * the wallet's class as for any payment, and for its refusal by the hold
     * ([DashSdkError.PlatformWallet.ShieldedTransferUnresolved]) the words of
     * [POOL_PAYMENT_REFUSED] in place of the error's own, which are those of
     * a refused transfer.
     */
    fun poolPaymentFailure(error: Throwable): PaymentFailure = PaymentFailure.of(error).let {
        if (error is DashSdkError.PlatformWallet.ShieldedTransferUnresolved) it.copy(detail = POOL_PAYMENT_REFUSED) else it
    }
}

/**
 * What the Delete Wallet confirmation says of the wallet's shielded transfers,
 * taken at the tap on Delete Wallet and kept while its dialog is open: whether
 * one of this session was being sent then ([wasRunning]), and the wallet's
 * hold as the last read answered ([hold], null until it has and where it could
 * not). Not read is not none, so the warning stands until the wallet answered.
 *
 * A transfer that ends while the dialog is open takes the warning nowhere
 * ([afterTransferBecame]): it may still go through, and a read from before
 * its record was saved does not list it. The hold is then read again, and
 * until that answer the confirmation says that it could not be read.
 */
internal data class ShieldedTransferAtDelete(val wasRunning: Boolean = false, val hold: ShieldedTransferHold? = null) {

    /** The wallet answered the latest read; null where it could not. */
    fun answered(hold: ShieldedTransferHold?) = copy(hold = hold)

    /**
     * This, or what takes its place now that the session's transfer of the
     * wallet is [running]: when the one that ran at the tap has ended, nothing
     * read before counts, and the hold is to be read again.
     */
    fun afterTransferBecame(running: ShieldedTransferCoordinator.State?): ShieldedTransferAtDelete =
        if (wasRunning && running !is ShieldedTransferCoordinator.State.InFlight) ShieldedTransferAtDelete() else this

    /** [ShieldedTransferHoldText.deleteWalletParagraph] of what is known for the dialog. */
    val paragraph: String? get() = ShieldedTransferHoldText.deleteWalletParagraph(hold, isRunning = wasRunning)

    companion object {
        /** At the tap: [running] is the session's transfer of the wallet, if it has one. */
        fun atTap(running: ShieldedTransferCoordinator.State?) =
            ShieldedTransferAtDelete(wasRunning = running is ShieldedTransferCoordinator.State.InFlight)
    }
}
