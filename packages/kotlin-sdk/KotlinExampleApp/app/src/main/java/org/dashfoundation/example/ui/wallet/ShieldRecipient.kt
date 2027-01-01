package org.dashfoundation.example.ui.wallet

import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager

/** Whom a shield from the Platform balance or an identity pays (← Swift `SendViewModel.ShieldRecipient`). */
internal enum class ShieldRecipient {
    /** This wallet's own default shielded address, which the self-shield credits. */
    OWN,

    /**
     * Any other address. Another address of this wallet's ordinary shielded
     * account is among them: Rust recognises and refuses it, with nothing
     * sent. So is the address of one of its identities' own accounts, which is
     * paid like anyone's. The SDK does not bridge Rust's answer yet, so the
     * form says what can happen.
     */
    SOMEONE_ELSE,

    /** The wallet could not say what its own address is. */
    NOT_KNOWN,
    ;

    companion object {
        fun of(recipientRaw43: ByteArray?, ownDefaultRaw43: ByteArray?): ShieldRecipient = when {
            recipientRaw43 == null || ownDefaultRaw43 == null -> NOT_KNOWN
            ownDefaultRaw43.contentEquals(recipientRaw43) -> OWN
            else -> SOMEONE_ELSE
        }
    }
}

/** Ask [manager] what its own address is, and compare. Unreadable is not known, never "someone else". */
internal suspend fun shieldRecipient(
    manager: PlatformWalletManager?,
    walletId: ByteArray,
    recipientRaw43: ByteArray?,
): ShieldRecipient {
    val own = try {
        manager?.shieldedDefaultAddress(walletId)
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }
    return ShieldRecipient.of(recipientRaw43, own)
}

/**
 * Why a shield to [recipient] is not sent, or null: the wallet could not say
 * whose the address is, or the form had shown something else ([shown]) when
 * Send was tapped.
 */
internal fun shieldRecipientRefusal(recipient: ShieldRecipient, shown: ShieldRecipient): String? = when {
    recipient == ShieldRecipient.NOT_KNOWN ->
        "This wallet's shielded address could not be read, so the recipient could not be checked. Nothing was sent."
    recipient != shown ->
        "Whom this payment goes to was not shown yet when Send was tapped. Nothing was sent. Review it and tap " +
            "Send again."
    else -> null
}

internal fun shieldToSomeoneElseNotice(fromIdentity: Boolean): String {
    val source = if (fromIdentity) "the identity's credits" else "this wallet's Platform addresses, except post-quantum ones"
    val fee = if (fromIdentity) "" else " The fee is at least the one shown, and has no limit."
    return "Pays the entered shielded address straight from $source, not this wallet's own default one. If it is " +
        "another address of this wallet's ordinary shielded account, the wallet refuses it and nothing is sent.$fee"
}

internal const val SHIELDED_TO_SOMEONE_ELSE =
    "Shielded to the recipient. They see it after their next shielded sync."
