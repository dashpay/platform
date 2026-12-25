package org.dashfoundation.example.ui.masternodes

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateMatch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.PlatformMasternode

/**
 * The state of [TrackedMasternodesScreen]: the tracked list, one search and
 * its matches. Rust reads the search text, does the lookup and keeps the
 * registry; this only holds what it answers.
 *
 * Everything here belongs to one wallet manager, which is one network. When
 * the screen is bound to another manager ([bind]) all of it is reset, and an
 * answer to a call made through the previous manager is dropped.
 *
 * [searchText] may be a private key. It lives in this object's memory only
 * (never in saved state), is cleared once a search returned a result, when
 * the manager changes and when the screen leaves ([forgetSearchText]), and
 * stays after a refused search so it can be corrected.
 */
internal class TrackedMasternodesViewModel : ViewModel() {

    var records by mutableStateOf<List<PlatformMasternode>>(emptyList())
        private set

    /** Why the tracked list could not be read; the list shown is then the one read before. */
    var listError by mutableStateOf<String?>(null)
        private set

    /** Whether a manager is bound, and whether it keeps tracked masternodes across a restart. */
    var hasManager by mutableStateOf(false)
        private set
    var durable by mutableStateOf(true)
        private set

    var searchText by mutableStateOf("")
        private set

    /** Off by default: the Platform lookup shows the key's hash to a node. */
    var searchPlatform by mutableStateOf(false)
    var searching by mutableStateOf(false)
        private set
    var result by mutableStateOf<MasternodeLocateResult?>(null)
        private set
    var searchError by mutableStateOf<String?>(null)
        private set

    var labelText by mutableStateOf("")
    var tracking by mutableStateOf(false)
        private set
    var trackError by mutableStateOf<String?>(null)
        private set

    private var owner: WeakReference<Any>? = null
    private var calls: TrackedMasternodeCalls? = null

    /** Counts manager changes: an answer whose call began under another count is dropped. */
    private var generation = 0

    /**
     * Show the tracked masternodes of [owner], the wallet manager [calls]
     * goes to; null for none. A new owner resets everything first. Called
     * each time the screen appears, so the list is read again then.
     */
    fun bind(owner: Any?, calls: TrackedMasternodeCalls?) {
        if (owner == null || calls == null || this.owner?.get() !== owner) {
            generation++
            this.owner = owner?.let(::WeakReference)
            records = emptyList()
            listError = null
            searchText = ""
            searching = false
            result = null
            searchError = null
            labelText = ""
            tracking = false
            trackError = null
        }
        // Also for the same manager: the screen gives the calls back each time it appears.
        this.calls = calls.takeIf { owner != null }
        hasManager = this.calls != null
        durable = this.calls?.durable ?: true
        reload()
    }

    fun onSearchTextChange(text: String) {
        if (!searching) searchText = text
    }

    /**
     * The screen left: nothing typed into the search field outlives it, and
     * neither does this object's hold on the manager, which [bind] gives
     * back when the screen returns.
     */
    fun screenLeft() {
        searchText = ""
        calls = null
    }

    fun reload() {
        val calls = calls ?: return
        val started = generation
        viewModelScope.launch { readList(calls, started) }
    }

    private suspend fun readList(calls: TrackedMasternodeCalls, started: Int) {
        try {
            val read = calls.tracked()
            if (started != generation) return
            records = read
            listError = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            if (started == generation) listError = describeError(e)
        }
    }

    fun search() {
        val calls = calls ?: return
        if (searching || searchText.isEmpty()) return
        val started = generation
        val query = searchText
        searching = true
        result = null
        searchError = null
        trackError = null
        viewModelScope.launch {
            try {
                val found = calls.locate(query, searchPlatform)
                if (started != generation) return@launch
                result = found
                searchText = ""
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started != generation) return@launch
                searchError = describeError(e)
            } finally {
                if (started == generation) searching = false
            }
            readList(calls, started)
        }
    }

    /**
     * Whether [match] is tracked now. Read from the current list: the
     * match's own flag is from the time of the search, and a masternode can
     * be tracked or untracked while its match is still on screen.
     */
    fun isTracked(match: MasternodeLocateMatch): Boolean =
        records.any { it.proTxHash.contentEquals(match.proTxHash) }

    fun track(match: MasternodeLocateMatch) {
        val calls = calls ?: return
        if (tracking) return
        val started = generation
        val label = labelText
        tracking = true
        viewModelScope.launch {
            try {
                calls.track(match.proTxHash, label)
                if (started != generation) return@launch
                labelText = ""
                trackError = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started != generation) return@launch
                trackError = describeError(e)
            } finally {
                if (started == generation) tracking = false
            }
            readList(calls, started)
        }
    }

    override fun onCleared() {
        searchText = ""
    }
}
