package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationKind
import org.dashfoundation.dashsdk.wallet.PendingOperationStatus
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.dashfoundation.example.util.Base58

/**
 * The words [PendingOperationsScreen] and the wallet's Delete confirmation show for pending
 * operations (← the static texts of `PendingOperationsView.swift` and
 * `WalletInfoView.deleteWalletMessage` in SwiftExampleApp). Every value worded here is
 * Rust's: whether an operation is open, stalled, or may be given up on is read from it,
 * never worked out.
 */
internal object PendingOperationText {

    /**
     * What the user accepts before an operation is given up on. The same limits are stated
     * on Rust's `abandon_pending_operation`.
     */
    const val ABANDON_WARNING =
        "This is not a cancel. The operation was handed to the network, or may have been: " +
            "it may already have executed, and it may still execute later. " +
            "Stopping only makes the wallet forget it and stop holding the addresses or the " +
            "identity it spends from. " +
            "It does not make sending again safe: if the operation executed, or executes later, " +
            "a new one can execute too, and you would pay twice. " +
            "Check the balance before you send again."

    /** Where the manager keeps its pending operations; "Reading…" before it was read. */
    fun storeLabel(status: PendingOperationStoreStatus?): String = when (status) {
        PendingOperationStoreStatus.DATABASE, PendingOperationStoreStatus.FILE ->
            "Kept on this device; a restart resumes them"
        PendingOperationStoreStatus.IN_MEMORY -> "Kept in memory; a restart forgets them"
        null -> "Reading…"
    }

    fun kindLabel(kind: PendingOperationKind): String = when (kind) {
        is PendingOperationKind.IdentityTopUpFromAddresses ->
            "Identity top-up from addresses → ${shortId(kind.identityId)}"
        is PendingOperationKind.IdentityCreditWithdrawal ->
            "Identity credit withdrawal ← ${shortId(kind.identityId)}"
        is PendingOperationKind.IdentityCreditTransfer ->
            "Identity credit transfer → ${shortId(kind.recipientId)} (from ${shortId(kind.identityId)})"
        is PendingOperationKind.IdentityCreditTransferToAddresses ->
            "Identity credit transfer to Platform address ← ${shortId(kind.identityId)}"
        PendingOperationKind.PlatformAddressTransfer -> "Platform address transfer"
        PendingOperationKind.PlatformAddressWithdrawal -> "Platform address withdrawal to Core"
        PendingOperationKind.ShieldFromAddresses -> "Shield from Platform addresses"
        is PendingOperationKind.ShieldFromIdentity ->
            "Shield from identity ← ${shortId(kind.identityId)}"
        is PendingOperationKind.Unknown -> "Unknown operation (kind ${kind.tag})"
    }

    private fun shortId(identityId: ByteArray): String = Base58.encode(identityId).take(8) + "…"

    fun statusLabel(operation: PendingOperation): String = when (val status = operation.status) {
        PendingOperationStatus.Recorded -> "Signing"
        PendingOperationStatus.Dispatched ->
            if (operation.isStalled) "Sent, outcome unknown (stalled)" else "Sent, outcome unknown"
        is PendingOperationStatus.Landed -> "Executed by block ${status.height}"
        is PendingOperationStatus.FailedPaid -> "Failed (code ${status.code}) at block ${status.height}"
        PendingOperationStatus.CannotLand -> "Did not execute"
        is PendingOperationStatus.Unattributed -> "Inputs used by block ${status.height}"
        PendingOperationStatus.Abandoned -> "Stopped by you"
        PendingOperationStatus.Unreadable -> "Unreadable by this version"
        is PendingOperationStatus.Unknown -> "Unknown status (${status.raw})"
    }

    /**
     * What the wallet is doing about an open operation. One this version cannot read is not
     * looked at: saying the wallet keeps looking would be false. For a status this app has
     * no word for, it does not know what the wallet is doing and says only that.
     */
    fun openNote(operation: PendingOperation): String = when {
        operation.status == PendingOperationStatus.Unreadable ->
            "This version cannot read it, so the wallet is not looking for its outcome. " +
                "It may have executed or may still execute."
        operation.status is PendingOperationStatus.Unknown ->
            "This version of the app cannot show where it stands. " +
                "It may have executed or may still execute."
        operation.isStalled ->
            "The wallet stopped sending it again and still looks for its outcome."
        else ->
            "Sent again ${operation.rebroadcasts} time(s); the wallet keeps looking for its outcome."
    }

    /**
     * The Delete Wallet confirmation. With open pending operations it also says that deleting
     * only removes their records. [openPendingOperations] is how many Rust lists as open, null
     * when they could not be listed: not listed is not none, so the warning stays.
     * [shieldedTransferParagraph] is what the wallet's hold after a shielded transfer adds
     * ([ShieldedTransferHoldText.deleteWalletParagraph]): Rust lists no shielded transfer among
     * the pending operations, and keeps its record through the deletion.
     */
    fun deleteWalletMessage(openPendingOperations: Int?, shieldedTransferParagraph: String? = null): String {
        val base = "This permanently removes the wallet, its mnemonic, and all " +
            "its identities/addresses from this device. This cannot be " +
            "undone unless you have backed up your recovery phrase."
        val shieldedTransfer = shieldedTransferParagraph?.let { "\n\n" + it }.orEmpty()
        if (openPendingOperations == 0) return base + shieldedTransfer
        val subject = when (openPendingOperations) {
            null -> "This wallet's pending operations could not be read. Any whose outcome is not known"
            1 -> "This wallet has 1 pending operation whose outcome is not known. It"
            else -> "This wallet has $openPendingOperations pending operations whose outcome is not known. They"
        }
        return base + "\n\n" + subject + " may already have executed or may still execute. " +
            "Deleting the wallet does not cancel anything: it only removes the records, and the " +
            "wallet stops looking for the outcome." + shieldedTransfer
    }
}
