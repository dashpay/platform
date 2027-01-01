package org.dashfoundation.example.ui.voting

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.maybeSentNote
import org.dashfoundation.example.util.paymentMayHaveGoneThrough

/**
 * One masternode vote at a time, and none after a vote that may have been
 * recorded until the person released it. Platform refuses a repeat of the
 * recorded choice and counts every change against the masternode, so a vote
 * whose outcome is not known is checked before another is cast.
 *
 * Whether a failed vote may have been recorded is the app's rule for every
 * write ([paymentMayHaveGoneThrough]). No read releases the hold. It is kept
 * in [saved], a vote the process ended in included; neither the vote nor a
 * key is saved. The vote runs here, so a rotation does not end it.
 */
class HeldVoteViewModel(private val saved: SavedStateHandle) : ViewModel() {
    var isBusy by mutableStateOf(false)
        private set

    /** A vote may have been recorded: none is cast until [release]. */
    var isHeld by mutableStateOf(saved.get<String>(STATE) == OUTSTANDING)
        private set

    /** How the last vote ended. */
    var message by mutableStateOf(if (isHeld) CLOSED_NOTE else null)
        private set
    var messageIsError by mutableStateOf(isHeld)
        private set

    /** Counts votes that ended recorded or maybe recorded: what was read before one is stale. */
    var recorded by mutableIntStateOf(0)
        private set

    /** Counts ended votes, whatever their outcome. */
    var ended by mutableIntStateOf(0)
        private set

    val permitsVote: Boolean get() = !isBusy && !isHeld

    /** Run [cast] unless a vote runs or is held; it answers the text shown for a recorded vote. */
    fun submit(cast: suspend () -> String) {
        if (!permitsVote) return
        isBusy = true
        message = null
        // Before the first suspension: Android may save the state while the vote runs.
        saved[STATE] = OUTSTANDING
        viewModelScope.launch {
            try {
                message = cast()
                messageIsError = false
                saved.remove<String>(STATE)
                recorded++
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                messageIsError = true
                val detail = errorMessageWithCode(e) ?: e.javaClass.simpleName
                if (paymentMayHaveGoneThrough(e)) {
                    isHeld = true
                    message = maybeSentNote(e, UNCONFIRMED_NOTE) + "\n\n" + detail
                    recorded++
                } else {
                    message = "Vote rejected: $detail"
                    saved.remove<String>(STATE)
                }
            } finally {
                isBusy = false
                ended++
            }
        }
    }

    /** The person checked whether the vote was recorded and lets the screen vote again. */
    fun release() {
        if (isBusy) return
        isHeld = false
        message = null
        saved.remove<String>(STATE)
    }

    internal companion object {
        private const val STATE = "voteState"
        private const val OUTSTANDING = "outstanding"
        const val UNCONFIRMED_NOTE =
            "Vote outcome unconfirmed. It may have been recorded; check before voting again."
        const val CLOSED_NOTE = "$UNCONFIRMED_NOTE\n\nThe app was closed before the outcome was known."
        const val RELEASE_LABEL = "Vote checked: release"
        const val RELEASE_DIALOG_TITLE = "Release this vote?"
        const val RELEASE_DIALOG_TEXT =
            "Release only after you have checked whether the vote was recorded. Platform refuses a " +
                "repeat of the recorded vote and limits how often a masternode changes it."
    }
}
