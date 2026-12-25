package org.dashfoundation.example.ui.wallet

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedShieldPreflight
import org.dashfoundation.dashsdk.wallet.shieldedShieldPreflightWithP2pqkh
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.shielded.formatCreditsExact

/**
 * What Rust said about shielding from the Platform payment account.
 * Port of `PlatformShieldQuote` in `PlatformSpendQuote.swift`.
 */
internal sealed interface PlatformShieldQuote {
    data class Known(val preflight: ShieldedShieldPreflight) : PlatformShieldQuote

    /** The preflight gave no answer, and why. */
    data class Failed(val message: String) : PlatformShieldQuote

    /**
     * Why a shield of [credits] (null while no amount is typed) must not be
     * sent, or null. Compares the amount to Rust's maximum; decides no input.
     */
    fun refusal(credits: Long?): String? = when (this) {
        is Failed -> "The shield could not be checked: $message"
        is Known -> when {
            !preflight.canShield -> preflight.reason ?: "This Platform account cannot shield right now."
            credits != null && credits > preflight.maxShieldableCredits ->
                "The most this Platform account can shield now is " +
                    "${formatCreditsExact(preflight.maxShieldableCredits)}."
            else -> null
        }
    }

    companion object {
        suspend fun read(manager: PlatformWalletManager, walletId: ByteArray): PlatformShieldQuote = try {
            Known(manager.shieldedShieldPreflightWithP2pqkh(walletId))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Failed((e as? DashSdkError)?.userMessage?.takeIf { it.isNotBlank() } ?: e.message ?: "unknown error")
        }
    }
}

/** The fee, the maximum and any refusal of [quote] for [credits] (← `send.platformShield.*`). */
@Composable
internal fun PlatformShieldQuoteRows(quote: PlatformShieldQuote?, credits: Long?) {
    val known = (quote as? PlatformShieldQuote.Known)?.preflight?.takeIf { it.canShield }
    LabeledContent(
        "Fee (at most)",
        known?.let { formatCreditsExact(it.feeReserveCredits) } ?: "—",
        modifier = Modifier.testTag("send.platformShield.feeReserve"),
    )
    LabeledContent(
        "Maximum",
        known?.let { formatCreditsExact(it.maxShieldableCredits) } ?: "—",
        modifier = Modifier.testTag("send.platformShield.max"),
    )
    quote?.refusal(credits)?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("send.platformShield.reason"),
        )
    }
}

/** ← Swift `PlatformRefusalText`'s wording of a fee above the limit. */
internal fun feeAboveLimitText(e: DashSdkError.PlatformWallet.AddressFeeAboveLimit): String =
    "The Platform fee is now up to ${formatCreditsExact(e.feeCredits)}, above the " +
        "${formatCreditsExact(e.maxFeeCredits)} that was shown. Review the new fee and confirm again. " +
        "Nothing was sent."
