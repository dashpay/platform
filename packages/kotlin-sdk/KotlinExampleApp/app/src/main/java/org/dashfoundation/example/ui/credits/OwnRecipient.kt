package org.dashfoundation.example.ui.credits

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.deriveP2pqkhAddresses
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.toHex

/**
 * Rust's answer to which of the wallet's own Platform addresses can be
 * credited, with the two requests a screen may make when it has none: ask
 * again, and derive the missing post-quantum addresses.
 * ← Swift `ReceiveAddressView.loadPlatformRecipient` / `derivePlatformAddresses`.
 */
@Stable
class OwnRecipientState internal constructor(
    initial: OwnFundingRecipient,
    private val scope: CoroutineScope,
    private val deriveMissing: suspend () -> Unit,
) {
    var recipient by mutableStateOf(initial)
        internal set
    var isDeriving by mutableStateOf(false)
        private set
    var deriveError by mutableStateOf<String?>(null)
        private set
    internal var epoch by mutableIntStateOf(0)
        private set

    fun askAgain() {
        epoch++
    }

    /** Rust reads the recovery phrase for this call; then asks again. */
    fun derive() {
        if (isDeriving) return
        isDeriving = true
        scope.launch {
            try {
                deriveMissing()
                deriveError = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                deriveError = "Couldn't derive post-quantum addresses: " +
                    ((e as? DashSdkError)?.userMessage ?: e.message)
            } finally {
                isDeriving = false
            }
            askAgain()
        }
    }
}

/**
 * Ask Rust which address of [walletId] in [accountIndex] can be credited,
 * while [enabled]. Asked anew once the wallet is loaded, and when one of its
 * post-quantum addresses was derived or used: Rust then offers the next one.
 * An address still unused stays on screen meanwhile. A null [accountIndex] is Rust's default account.
 */
@Composable
fun rememberOwnRecipient(
    walletId: ByteArray?,
    accountIndex: Int? = null,
    enabled: Boolean = true,
): OwnRecipientState {
    val container = LocalAppContainer.current
    val wallet = rememberManagedWalletFor(walletId)
    val scope = rememberCoroutineScope()
    val state = remember(wallet, accountIndex) {
        val initial = if (wallet == null) {
            OwnFundingRecipient.Unavailable(WALLET_NOT_LOADED, canDerive = false)
        } else {
            OwnFundingRecipient.Asking
        }
        OwnRecipientState(initial, scope) {
            val manager = container.walletManagerStore.activeManager.value
            if (wallet == null || manager == null) error(WALLET_NOT_LOADED)
            wallet.deriveP2pqkhAddresses(manager.mnemonicResolverHandle)
        }
    }
    // How many post-quantum addresses are stored, and the hashes of the used ones.
    val stored by remember(walletId?.toHex()) {
        container.database.platformP2pqkhAddressDao().observeByWallet(walletId ?: ByteArray(0))
            .map { rows -> rows.size to rows.filter { it.isUsed }.map { it.addressHash.toHex() }.toSet() }
            .distinctUntilChanged()
    }.collectAsStateWithLifecycle(initialValue = 0 to emptySet())
    LaunchedEffect(state, state.epoch, enabled, stored) {
        if (!enabled || wallet == null) return@LaunchedEffect
        if (!state.recipient.staysShownWhileAsking(stored.second)) state.recipient = OwnFundingRecipient.Asking
        state.recipient = if (accountIndex == null) {
            OwnFundingRecipient.ask(wallet)
        } else {
            OwnFundingRecipient.ask(wallet, accountIndex)
        }
    }
    return state
}

private const val WALLET_NOT_LOADED = "The wallet isn't loaded."

/** Whether an answer may stay on screen while Rust is asked again: not an address that was used meanwhile. */
internal fun OwnFundingRecipient.staysShownWhileAsking(usedHashesHex: Set<String>): Boolean = when (this) {
    is OwnFundingRecipient.PostQuantum -> address.hash.toHex() !in usedHashesHex
    OwnFundingRecipient.Classical, OwnFundingRecipient.Asking -> true
    is OwnFundingRecipient.Unavailable -> false
}

/** Shown while Rust is being asked. [tagPrefix] names the screen in the test tags. */
@Composable
fun OwnRecipientAsking(tagPrefix: String) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
        Text(
            "Asking the wallet which Platform address the network credits…",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(start = 8.dp).testTag("$tagPrefix.asking"),
        )
    }
}

/**
 * What the user can do when Rust offered no address: derive the missing ones
 * where Rust says some are left, or ask again.
 */
@Composable
fun OwnRecipientActions(state: OwnRecipientState, tagPrefix: String) {
    val unavailable = state.recipient as? OwnFundingRecipient.Unavailable ?: return
    state.deriveError?.let {
        Text(
            it,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.testTag("$tagPrefix.deriveError"),
        )
    }
    if (unavailable.canDerive) {
        Button(
            onClick = state::derive,
            enabled = !state.isDeriving,
            modifier = Modifier.testTag("$tagPrefix.derive"),
        ) { Text(if (state.isDeriving) "Deriving…" else "Derive Post-Quantum Addresses") }
        Text(
            "Deriving reads this wallet's recovery phrase from the Keystore.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    TextButton(
        onClick = state::askAgain,
        enabled = !state.isDeriving,
        modifier = Modifier.testTag("$tagPrefix.askAgain"),
    ) { Text("Ask Again") }
}
