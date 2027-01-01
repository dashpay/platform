package org.dashfoundation.example.ui.masternodes

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.IdentityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.MasternodeCapabilities
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.MasternodeKeyVerification
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.WithdrawalPayout
import org.dashfoundation.dashsdk.wallet.identityWithdrawalAmounts
import org.dashfoundation.dashsdk.wallet.locateMasternode
import org.dashfoundation.dashsdk.wallet.refreshTrackedMasternode
import org.dashfoundation.dashsdk.wallet.setTrackedMasternodeLabel
import org.dashfoundation.dashsdk.wallet.trackMasternode
import org.dashfoundation.dashsdk.wallet.trackedMasternodeWithdraw
import org.dashfoundation.dashsdk.wallet.trackedMasternodes
import org.dashfoundation.dashsdk.wallet.trackedMasternodesAreDurable
import org.dashfoundation.dashsdk.wallet.untrackMasternode
import org.dashfoundation.dashsdk.wallet.verifyMasternodeKey
import org.dashfoundation.dashsdk.wallet.withdrawalPayout
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.KeyLimitsFormatting
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.maybeSentNote
import org.dashfoundation.example.util.toDisplayHashHex
import org.dashfoundation.example.util.withConsensusCode

/**
 * The SDK calls the tracked masternode screens make, behind an interface so
 * the view models are tested on the JVM without the native library. Each
 * function is one SDK call; nothing is decided here.
 */
internal interface TrackedMasternodeCalls {
    /** Whether tracked masternodes are still tracked after a restart. */
    val durable: Boolean

    suspend fun tracked(): List<PlatformMasternode>

    suspend fun locate(query: String, searchPlatform: Boolean): MasternodeLocateResult

    suspend fun track(proTxHash: ByteArray, label: String?): PlatformMasternode

    suspend fun untrack(proTxHash: ByteArray): Boolean

    suspend fun setLabel(proTxHash: ByteArray, label: String?)

    suspend fun refresh(proTxHash: ByteArray): PlatformMasternode

    /** The SDK's local check of [key] against [role]: no network, nothing sent. */
    suspend fun verifyKey(proTxHash: ByteArray, role: MasternodeKeyRole, key: String): MasternodeKeyVerification

    /** The key roles Rust says can sign a withdrawal, in the SDK's order. */
    suspend fun withdrawalRoles(): List<MasternodeKeyRole>

    /** What Rust says a withdrawal from a balance of [balance] credits may be. */
    suspend fun withdrawalAmounts(balance: Long): IdentityWithdrawalAmounts

    /** The Core fee of a withdrawal of [amount] credits and what arrives. */
    suspend fun withdrawalPayout(amount: Long): WithdrawalPayout

    suspend fun withdraw(
        proTxHash: ByteArray,
        amountCredits: Long,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String?,
    ): Long
}

/** [TrackedMasternodeCalls] over a live [PlatformWalletManager]. */
internal class ManagerTrackedMasternodeCalls(private val manager: PlatformWalletManager) : TrackedMasternodeCalls {
    override val durable: Boolean get() = manager.trackedMasternodesAreDurable

    override suspend fun tracked(): List<PlatformMasternode> = manager.trackedMasternodes()

    override suspend fun locate(query: String, searchPlatform: Boolean): MasternodeLocateResult =
        manager.locateMasternode(query, searchPlatform)

    override suspend fun track(proTxHash: ByteArray, label: String?): PlatformMasternode =
        manager.trackMasternode(proTxHash, label)

    override suspend fun untrack(proTxHash: ByteArray): Boolean = manager.untrackMasternode(proTxHash)

    override suspend fun setLabel(proTxHash: ByteArray, label: String?) =
        manager.setTrackedMasternodeLabel(proTxHash, label)

    override suspend fun refresh(proTxHash: ByteArray): PlatformMasternode =
        manager.refreshTrackedMasternode(proTxHash)

    override suspend fun verifyKey(
        proTxHash: ByteArray,
        role: MasternodeKeyRole,
        key: String,
    ): MasternodeKeyVerification = manager.verifyMasternodeKey(proTxHash, role, key)

    override suspend fun withdrawalRoles(): List<MasternodeKeyRole> = withContext(Dispatchers.IO) {
        MasternodeKeyRole.entries.filter { MasternodeCapabilities.holding(setOf(it)).canWithdraw }
    }

    override suspend fun withdrawalAmounts(balance: Long): IdentityWithdrawalAmounts =
        manager.identityWithdrawalAmounts(balance)

    override suspend fun withdrawalPayout(amount: Long): WithdrawalPayout = manager.withdrawalPayout(amount)

    override suspend fun withdraw(
        proTxHash: ByteArray,
        amountCredits: Long,
        role: MasternodeKeyRole,
        key: String,
        destinationAddress: String?,
    ): Long = manager.trackedMasternodeWithdraw(proTxHash, amountCredits, role, key, destinationAddress)
}

/**
 * How the tracked masternode screens word the SDK's masternode records
 * (← `MasternodeDisplay.swift`, dashpay/platform#7743).
 */
internal object MasternodeDisplay {
    /** A wire-order proTxHash as "a1b2c3…d4e5f6" in display order: the `<short>` of the screens' tags. */
    fun proTxHashShort(proTxHash: ByteArray): String {
        val hex = proTxHash.toDisplayHashHex()
        return if (hex.length < 12) hex else "${hex.take(6)}…${hex.takeLast(6)}"
    }

    fun typeName(isEvonode: Boolean): String = if (isEvonode) "Evonode" else "Masternode"

    /** The status discriminant of a record in words (← `MasternodeStatus.displayName`). */
    fun statusName(status: Int): String = when (status) {
        0 -> "Active"
        1 -> "Inactive"
        2 -> "Retired"
        else -> "Unknown"
    }

    fun roleName(role: MasternodeKeyRole): String = when (role) {
        MasternodeKeyRole.OWNER -> "Owner"
        MasternodeKeyRole.VOTING -> "Voting"
        MasternodeKeyRole.OPERATOR -> "Operator"
        MasternodeKeyRole.PLATFORM_NODE -> "Platform node"
        MasternodeKeyRole.OWNER_PAYOUT -> "Payout address"
        MasternodeKeyRole.OPERATOR_PAYOUT -> "Operator payout address"
    }

    /** The name of a role as the withdrawal form's key picker offers it. */
    fun withdrawalKeyName(role: MasternodeKeyRole): String = when (role) {
        MasternodeKeyRole.OWNER -> "Owner key"
        MasternodeKeyRole.OWNER_PAYOUT -> "Payout address key"
        else -> "${roleName(role)} key"
    }
}

/**
 * What the tracked masternode screens need of a masternode's Platform
 * credits: whose balance to read, which typed amounts it offers to withdraw,
 * and how a failed withdrawal reads (← `MasternodeCredits.swift`,
 * dashpay/platform#7743).
 */
internal object MasternodeCredits {
    /**
     * The Platform identity id of a masternode, as the balance query takes
     * it: its proTxHash in display order (the records carry wire order).
     */
    fun identityIdBase58(proTxHash: ByteArray): String = Base58.encode(proTxHash.reversedArray())

    /**
     * The credits [amountText] (DASH, as typed) stands for, or null when it
     * is not an amount or is outside [amounts], what Rust says a withdrawal
     * may be. Null keeps the form's Withdraw button off: the node refuses such
     * an amount only after it was signed and sent, which would hold the form.
     */
    fun withdrawalAmount(amountText: String, amounts: IdentityWithdrawalAmounts): Long? {
        val maximum = amounts.maximum ?: return null
        val credits = KeyLimitsFormatting.credits(fromDash = amountText) ?: return null
        if (credits > maximum.toULong()) return null
        return credits.toLong().takeIf { it >= amounts.minimum }
    }

    /** What the form says about [amounts] while no amount in them is typed. */
    fun amountNote(amounts: IdentityWithdrawalAmounts): String {
        val minimum = KeyLimitsFormatting.dash(amounts.minimum.toULong())
        val maximum = amounts.maximum
            ?: return "The balance is too small to withdraw. It has to cover the smallest withdrawal, " +
                "$minimum, and ${KeyLimitsFormatting.dash(amounts.feeReserve.toULong())} for the fee."
        return "Enter an amount from $minimum to ${KeyLimitsFormatting.dash(maximum.toULong())}."
    }

    /**
     * Whether an error thrown by the withdraw call holds the form, so that
     * no second withdrawal is offered until the person released the hold.
     *
     * The app's rule for every payment, with nothing added for this call:
     * what [PaymentFailure] says holds its slot. That is a failure Rust
     * classed as possibly sent or as holding a lock, and a failure with no
     * class at all, which is how the result of a paid call arrives when Rust
     * could not hand it back; a throwable that is not an SDK error has no
     * class either. Only a failure Rust classed as not sent (a key that is
     * not the chosen role's, a destination of another network) is an
     * ordinary error to correct and send again. The
     * masternode-withdrawal-unconfirmed error (code 42) holds by its type,
     * whatever class it came with. Never read from an error's text.
     *
     * Key text that cannot be read never gets here: the form runs the SDK's
     * local key check first ([keyCheckFailedText]).
     */
    fun mayHaveBeenSent(error: Throwable): Boolean =
        error is DashSdkError.PlatformWallet.MasternodeWithdrawalUnconfirmed ||
            PaymentFailure.of(error).holdsSlot

    /**
     * What the form shows when the SDK's local key check throws, for example
     * on text that is not a key or a WIF of another network. The check runs
     * before the withdrawal is submitted, so nothing was sent and the form
     * is not held.
     */
    fun keyCheckFailedText(error: Throwable): String = "Nothing was sent. ${describeError(error)}"

    /** The text of a withdrawal whose outcome is not known, shown while it holds the form. */
    fun unconfirmedText(error: Throwable): String =
        maybeSentNote(error, UNCONFIRMED_NOTE) + "\n\n" + describeError(error)

    const val UNCONFIRMED_NOTE: String =
        "The withdrawal may have reached the network, but its result couldn't be confirmed: " +
            "it may have gone through. Check whether it went through before trying again."

    /**
     * What the screen shows of a withdrawal whose outcome never reached it
     * (the process ended while it ran): nothing came back, so its outcome is
     * not known.
     */
    const val OUTCOME_NOT_RECEIVED_TEXT: String =
        "$UNCONFIRMED_NOTE\n\nThe app was closed before the outcome was known."

    /**
     * The balances shown under a held withdrawal's text: the one the
     * withdrawal was submitted on and, once a read since then returned one,
     * the one last read. Shown to inform; it says nothing about what the
     * numbers mean and releases nothing. Null without a balance at submission.
     */
    fun heldBalancesText(submitted: Long?, now: Long?): String? {
        if (submitted == null) return null
        val submittedPart = "Balance when submitted: ${KeyLimitsFormatting.dash(submitted.toULong())}."
        return if (now == null) submittedPart else "$submittedPart Balance now: ${KeyLimitsFormatting.dash(now.toULong())}."
    }

    const val RELEASE_LABEL: String = "Withdrawal checked: release"
    const val RELEASE_DIALOG_TITLE: String = "Release this withdrawal?"
    const val RELEASE_DIALOG_TEXT: String =
        "Release only after you have checked whether the withdrawal went through, for example " +
            "that the payout arrived on Core or that the balance went down by its amount. " +
            "A new withdrawal may otherwise pay twice."
}

/** [error] in words for a screen: the SDK's own text, then Platform's consensus code when it carries one. */
internal fun describeError(error: Throwable): String = withConsensusCode(
    (error as? DashSdkError)?.userMessage?.takeIf { it.isNotBlank() }
        ?: error.message?.takeIf { it.isNotBlank() }
        ?: error.javaClass.simpleName,
    error,
)
