package org.dashfoundation.example.ui.shielded

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.produceState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.ui.dashpay.ShieldedIdentityBalanceRead
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * The balance of the shielded account of the wallet's identity [identityIdHex],
 * read when the screen opens and again when one of [reloads] changes, such as the
 * count of shielded syncs. A busy wallet is asked again after [BUSY_READ_RETRY_MS].
 */
@Composable
internal fun rememberIdentityBalance(
    manager: PlatformWalletManager?,
    walletId: ByteArray?,
    identityIdHex: String,
    vararg reloads: Any?,
): ShieldedIdentityBalanceRead = key(manager, identityIdHex) {
    // Under its own key, so one identity's balance never stands for another's
    val read by produceState(ShieldedIdentityBalanceRead(), walletId?.toHex(), *reloads) {
        if (manager == null || walletId == null) return@produceState
        do {
            value = try {
                value.applySuccess(manager.shieldedIdentityBalance(walletId, identityIdHex.hexToBytes()))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                value.applyFailure(e)
            }
            if (value.isBusy) delay(BUSY_READ_RETRY_MS)
        } while (value.isBusy)
    }
    read
}
