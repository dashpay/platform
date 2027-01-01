package org.dashfoundation.example.ui.voting

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import java.lang.ref.WeakReference
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.voting.EmergencySwitchFlip
import org.dashfoundation.dashsdk.voting.EmergencySwitchStatus
import org.dashfoundation.example.util.errorMessageWithCode

/** The reads of [EmergencySwitchVoteScreen], an interface so they are tested without the native library. */
internal interface EmergencySwitchReads {
    /** The switches that exist on the network, in the SDK's order. */
    suspend fun switches(): List<EmergencySwitchStatus>

    /** One page of a switch's flips, after the evonode [startAfter] (wire order). */
    suspend fun flips(emergencySwitch: String, startAfter: ByteArray?, limit: Int): List<EmergencySwitchFlip>
}

/**
 * What [EmergencySwitchVoteScreen] reads: the switches to pick from and the
 * evonodes that flipped the picked one. Everything belongs to one SDK, which
 * is one network; an answer to a question no longer asked is dropped.
 */
internal class EmergencySwitchVoteViewModel : ViewModel() {
    var switches by mutableStateOf<List<EmergencySwitchStatus>>(emptyList())
        private set
    var switchesError by mutableStateOf<String?>(null)
        private set

    /** The picked switch's name; the first one until another is picked. */
    var selected by mutableStateOf<String?>(null)
        private set
    val selectedStatus: EmergencySwitchStatus? get() = switches.firstOrNull { it.emergencySwitch == selected }

    /** The flips read so far; null until the first page answered. */
    var flips by mutableStateOf<List<EmergencySwitchFlip>?>(null)
        private set

    /** Whether the last page was full, so another may follow. */
    var hasMoreFlips by mutableStateOf(false)
        private set
    var flipsLoading by mutableStateOf(false)
        private set
    var flipsError by mutableStateOf<String?>(null)
        private set

    private var source: WeakReference<Any>? = null
    private var reads: EmergencySwitchReads? = null
    private var switchReads = 0
    private var flipReads = 0

    /** Read from [source], the SDK [reads] calls; null for none yet. The same source changes nothing. */
    fun bind(source: Any?, reads: EmergencySwitchReads?) {
        if (source != null && this.source?.get() === source) return
        this.source = source?.let(::WeakReference)
        this.reads = reads.takeIf { source != null }
        switches = emptyList()
        switchesError = null
        selected = null
        clearFlips()
        refresh()
    }

    /** Read the switches again, and the first page of the picked switch's flips. */
    fun refresh() {
        val reads = reads ?: return
        val read = ++switchReads
        viewModelScope.launch {
            try {
                val answer = reads.switches()
                if (read != switchReads) return@launch
                switches = answer
                switchesError = null
                if (answer.none { it.emergencySwitch == selected }) {
                    selected = answer.firstOrNull()?.emergencySwitch
                }
                loadFlips()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (read == switchReads) switchesError = describe(e)
            }
        }
    }

    fun select(emergencySwitch: String) {
        if (emergencySwitch == selected) return
        selected = emergencySwitch
        clearFlips()
        loadFlips()
    }

    /** The first page of the picked switch's flips. */
    fun loadFlips() = readFlips(after = null)

    /** The page after the last flip shown. */
    fun loadMoreFlips() {
        if (!hasMoreFlips || flipsLoading) return
        // A hash that does not parse cannot be paged after: reading from the start would repeat the list.
        readFlips(after = flips?.lastOrNull()?.proTxHashBytes ?: return)
    }

    private fun readFlips(after: ByteArray?) {
        val reads = reads ?: return
        val emergencySwitch = selected ?: return
        val read = ++flipReads
        flipsLoading = true
        flipsError = null
        viewModelScope.launch {
            try {
                val page = reads.flips(emergencySwitch, after, FLIPS_PAGE)
                if (read != flipReads) return@launch
                flips = if (after == null) page else flips.orEmpty() + page
                hasMoreFlips = page.size >= FLIPS_PAGE
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (read == flipReads) flipsError = describe(e)
            } finally {
                if (read == flipReads) flipsLoading = false
            }
        }
    }

    private fun clearFlips() {
        flipReads++
        flips = null
        hasMoreFlips = false
        flipsLoading = false
        flipsError = null
    }

    private fun describe(e: Exception): String = "Loading failed: ${errorMessageWithCode(e) ?: e.javaClass.simpleName}"

    internal companion object {
        const val FLIPS_PAGE = 50
    }
}

/** What the confirmation says a vote does, for the switch [title]. */
internal fun emergencySwitchVoteEffect(flip: Boolean, title: String): String = if (flip) {
    "This evonode votes to flip \"$title\". When enough evonodes flip it, the feature it gates is " +
        "paused for the whole network, and a larger share turns it off until a later protocol " +
        "version. An evonode can change its flip only a limited number of times."
} else {
    "This evonode takes back its flip of \"$title\". Platform refuses that while the feature is " +
        "paused, and counts it against the limited number of times an evonode can change its flip."
}

/** One flip in words: the hash in the wire order the vote takes. */
internal fun emergencySwitchFlipText(flip: EmergencySwitchFlip): String {
    val changes = if (flip.changes == 1) "1 change" else "${flip.changes} changes"
    return "${if (flip.flipped) "Flipped" else "Withdrawn"} · $changes"
}
