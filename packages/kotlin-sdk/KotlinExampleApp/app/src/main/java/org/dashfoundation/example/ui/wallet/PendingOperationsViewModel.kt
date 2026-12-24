package org.dashfoundation.example.ui.wallet

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus

/**
 * The calls [PendingOperationsViewModel] makes on a wallet manager for one wallet, passed in
 * so the view model is tested without a native library.
 */
class PendingOperationsAccess(
    /** `PlatformWalletManager.pendingOperationStoreStatus()`. */
    val storeStatus: suspend () -> PendingOperationStoreStatus,
    /** `PlatformWalletManager.pendingOperations(walletId)`. */
    val operations: suspend () -> List<PendingOperation>,
    /**
     * `PlatformWalletManager.abandonPendingOperation` for the operation with this id, with
     * the possible execution acknowledged.
     */
    val abandon: suspend (operationId: ByteArray) -> Unit,
)

/**
 * What [PendingOperationsScreen] shows.
 *
 * @property operations the rows Rust last returned, oldest first; null before the first read
 *   finished and after a read that failed.
 * @property storeStatus where the manager keeps them; null until read.
 * @property loadError why the last read failed.
 * @property refreshing a read the user asked for is running.
 * @property abandoning a give-up is running: the screen offers no other one until it ends.
 * @property abandonError why Rust refused a give-up, until dismissed.
 */
data class PendingOperationsState(
    val operations: List<PendingOperation>? = null,
    val storeStatus: PendingOperationStoreStatus? = null,
    val loadError: String? = null,
    val refreshing: Boolean = false,
    val abandoning: Boolean = false,
    val abandonError: String? = null,
)

/**
 * The pending operations of one wallet as [PendingOperationsScreen] shows them (← the state
 * and `reload` / `abandon` of `PendingOperationsView.swift`).
 *
 * Reads are keyed by the manager they go to, held weakly: a network switch replaces the
 * manager, and the rows of the old one are not shown for the new one. An answer that arrives
 * after a newer read started is dropped.
 */
class PendingOperationsViewModel : ViewModel() {

    var state by mutableStateOf(PendingOperationsState())
        private set

    private var source: WeakReference<Any>? = null
    private var loadJob: Job? = null
    private var abandonJob: Job? = null
    private var generation = 0

    /**
     * Read the store status and the rows through [access] from [source], the manager it
     * calls. A new read replaces the one running. [userAsked] marks a pull to refresh, which
     * shows its indicator.
     */
    fun load(source: Any, access: PendingOperationsAccess, userAsked: Boolean = false) {
        prepare(source, userAsked)
        val current = generation
        loadJob = viewModelScope.launch { read(current, access) }
    }

    /**
     * Give up on [operationId] through [access], then read again whatever happened: Rust does
     * not promise an event for a give-up, and a refused one may have been refused because
     * the operation moved on. The caller has shown [PendingOperationText.ABANDON_WARNING] and
     * the user confirmed it.
     *
     * A give-up is not a read: a read that starts meanwhile (the poll, an event) does not
     * cancel it or hide why it was refused. One runs at a time, and the state says so
     * ([PendingOperationsState.abandoning]) for the screen to offer no other one meanwhile; a
     * second one asked for anyway is not started.
     */
    fun abandon(source: Any, access: PendingOperationsAccess, operationId: ByteArray) {
        if (abandonJob?.isActive == true) return
        state = state.copy(abandoning = true)
        abandonJob = viewModelScope.launch {
            val refused = try {
                access.abandon(operationId)
                null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                message(e)
            }
            state = state.copy(abandoning = false, abandonError = refused ?: state.abandonError)
            // The rows of the manager now shown are read again; another manager's are not.
            if (this@PendingOperationsViewModel.source?.get() === source) load(source, access)
        }
    }

    fun dismissAbandonError() {
        state = state.copy(abandonError = null)
    }

    /** There is no manager to read from (it is being built, or failed to build). */
    fun unavailable() {
        loadJob?.cancel()
        generation++
        source = null
        state = PendingOperationsState(
            loadError = "Wallet manager is not available.",
            abandoning = state.abandoning,
            abandonError = state.abandonError,
        )
    }

    private fun prepare(source: Any, userAsked: Boolean) {
        val sameSource = this.source?.get() === source
        this.source = WeakReference(source)
        loadJob?.cancel()
        generation++
        // Another manager's rows are not this one's.
        val kept = if (sameSource) {
            state
        } else {
            PendingOperationsState(abandoning = state.abandoning, abandonError = state.abandonError)
        }
        state = kept.copy(refreshing = userAsked)
    }

    private suspend fun read(current: Int, access: PendingOperationsAccess) {
        // The store first, as the screen does on iOS: without it nothing is shown as read.
        val status = try {
            access.storeStatus()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // Rows read before are not shown as what the store holds now.
            publish(current) {
                it.copy(storeStatus = null, operations = null, loadError = message(e), refreshing = false)
            }
            return
        }
        try {
            val rows = access.operations()
            publish(current) {
                it.copy(storeStatus = status, operations = rows, loadError = null, refreshing = false)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            publish(current) {
                it.copy(storeStatus = status, operations = null, loadError = message(e), refreshing = false)
            }
        }
    }

    private inline fun publish(current: Int, change: (PendingOperationsState) -> PendingOperationsState) {
        if (current == generation) state = change(state)
    }

    private fun message(e: Exception): String =
        (e as? DashSdkError)?.userMessage?.takeIf { it.isNotEmpty() }
            ?: e.message
            ?: e::class.simpleName
            ?: "Unknown error"
}
