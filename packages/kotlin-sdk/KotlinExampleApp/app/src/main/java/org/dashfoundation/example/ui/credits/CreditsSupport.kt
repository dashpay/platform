package org.dashfoundation.example.ui.credits

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.flow.MutableStateFlow
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.util.PlatformAccountFunds
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.toHex

/**
 * Resolve the live [ManagedPlatformWallet] that owns [walletId] from the
 * active [org.dashfoundation.dashsdk.wallet.PlatformWalletManager], or null
 * if the wallet isn't loaded (watch-only / loaded identity, or the manager
 * hasn't activated). The credits screens need the wallet handle + the
 * manager's signer to sign the state transition.
 *
 * Shared by the Top Up / Transfer / Withdraw credits screens, which are all
 * keyed on an identity id and reach the wallet through
 * [org.dashfoundation.dashsdk.persistence.entities.IdentityEntity.walletId].
 */
@Composable
fun rememberManagedWalletFor(walletId: ByteArray?): ManagedPlatformWallet? {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap<String, ManagedPlatformWallet>())
    }.collectAsStateWithLifecycle()
    if (walletId == null) return null
    val hex = remember(walletId) { walletId.joinToString("") { "%02x".format(it) } }
    return walletsMap[hex]
}

/**
 * The Platform payment accounts of [walletId] that hold credits, on P2PKH and
 * post-quantum addresses together, live from Room. None for a null wallet. Empty while [minInput],
 * the least a P2PKH address must hold to be spent from, is not known (null).
 */
@Composable
fun rememberPlatformAccountFunds(walletId: ByteArray?, minInput: Long? = 0L): List<PlatformAccountFunds> {
    val database = LocalAppContainer.current.database
    // Keyed on the id's content: an array is only equal to itself.
    val key = walletId?.toHex()
    val id = remember(key) { walletId ?: ByteArray(0) }
    val classical by remember(key) { database.platformAddressDao().observeByWallet(id) }
        .collectAsStateWithLifecycle(initialValue = emptyList())
    val postQuantum by remember(key) { database.platformP2pqkhAddressDao().observeByWallet(id) }
        .collectAsStateWithLifecycle(initialValue = emptyList())
    return remember(classical, postQuantum, minInput) {
        minInput?.let { PlatformAccountFunds.of(classical, postQuantum, it) }.orEmpty()
    }
}

/** The post-quantum part of the picked account's balance; nothing when it has none. */
@Composable
internal fun PostQuantumPart(funds: PlatformAccountFunds?, tagPrefix: String) {
    if (funds == null || funds.postQuantum <= 0) return
    LabeledContent(
        "Post-quantum part",
        formatCredits(funds.postQuantum),
        modifier = Modifier.testTag("$tagPrefix.postQuantumCredits"),
    )
}
