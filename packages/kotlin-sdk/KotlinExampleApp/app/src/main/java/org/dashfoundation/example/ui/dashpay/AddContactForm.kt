package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

internal enum class AddMode { DPNS, IDENTITY_ID }

/** What the search for a username came to. */
internal sealed interface SearchState {
    data object Idle : SearchState
    data object Searching : SearchState
    data object NotFound : SearchState
    data class Found(val results: List<DpnsSearchResult>) : SearchState
}

/** The owner of a scanned contact QR. */
internal data class ScannedOwner(val username: String, val identityIdHex: String)

/**
 * What the user put into the Add Contact form and what it waits for. It is
 * kept when Android makes the screen anew, as it does when the device turns.
 */
@Stable
internal class AddContactForm {
    var mode by mutableStateOf(AddMode.DPNS)
    var searchText by mutableStateOf("")
        private set
    var selectedResult by mutableStateOf<DpnsSearchResult?>(null)
    var searchState by mutableStateOf<SearchState>(SearchState.Idle)

    /**
     * The contact picked from the search, while the search is what the form
     * shows: a pasted id is somebody else.
     */
    val shownResult: DpnsSearchResult? get() = selectedResult.takeIf { mode == AddMode.DPNS }
    var idText by mutableStateOf("")
    var accountLabel by mutableStateOf("")

    /**
     * Send a private contact request (protocol version 15): paid from the
     * wallet's shielded balance, so nothing on chain names either side.
     */
    var sendPrivately by mutableStateOf(false)

    /**
     * It is being found out how a recipient is reached, before an older send or
     * for a scanned code. That ends with the screen, with nothing sent: the next
     * one finds this set and says so ([STOPPED_WITH_SCREEN_MESSAGE]).
     */
    var isChecking by mutableStateOf(false)

    /**
     * The owner of a scanned code while the user is asked whether to send, and
     * pay for, a request through a key exchange to them.
     */
    var ownerToConfirm by mutableStateOf<ScannedOwner?>(null)

    /** The submission the collision dialog asks about, as fixed at the tap. */
    var collision by mutableStateOf<ContactRequestSubmission?>(null)

    /**
     * The contact (lower hex) the form's last request through a key exchange
     * is for. [KeyExchangeRequestCoordinator] has the request itself.
     */
    var submittedTo by mutableStateOf<String?>(null)
        private set

    /** Whether that one was for the owner of a scanned code. */
    var submittedFromQr by mutableStateOf(false)
        private set

    /** An older send or accept of this form runs. It lives as long as the screen does. */
    var isSendingOlder by mutableStateOf(false)

    /**
     * What the user types ends the choice made for the text before, and what was
     * found for it, at once: Send can never go to a recipient that the field no
     * longer names.
     */
    fun search(text: String) {
        if (text == searchText) return
        searchText = text
        selectedResult = null
        searchState = SearchState.Idle
    }

    /**
     * Send was tapped ([isChecking] is set): looks whether the recipient of
     * [submission] sent a request that waits ([theirRequestWaits]), then asks
     * ([collision]) or [send]s. Nothing goes out past that look: one that failed,
     * or that ended with its screen, sends nothing. Returns why it failed, null
     * when it did not. What a screen leaves unfinished stays in [isChecking], for
     * the next one to say.
     */
    suspend fun submit(
        submission: ContactRequestSubmission,
        theirRequestWaits: suspend () -> Boolean,
        send: (ContactRequestSubmission) -> Unit,
    ): String? {
        val waits = try {
            theirRequestWaits()
        } catch (e: Exception) {
            currentCoroutineContext().ensureActive()
            isChecking = false
            return "It could not be read whether this contact sent you a request, so nothing was sent. " +
                "Try again. ${errorMessageWithCode(e).orEmpty()}"
        }
        currentCoroutineContext().ensureActive()
        isChecking = false
        if (waits) collision = submission else send(submission)
        return null
    }

    /**
     * What a form says that comes back while it was still being found out how somebody
     * is reached: the look ended with the screen that made it, before anything was
     * built. Null where none ran.
     */
    fun stoppedWithScreen(): String? {
        if (!isChecking) return null
        isChecking = false
        return STOPPED_WITH_SCREEN_MESSAGE
    }

    fun submitted(contactIdHex: String, fromQr: Boolean) {
        submittedTo = contactIdHex
        submittedFromQr = fromQr
    }

    companion object {
        /**
         * Keeps nothing while an older send runs: that one is lost with the
         * screen, and a form that came back filled would offer it again.
         */
        val Saver: Saver<AddContactForm, Any> = Saver(
            save = { form ->
                if (form.isSendingOlder) {
                    null
                } else {
                    arrayListOf<Any?>(
                        form.mode.name,
                        form.searchText,
                        form.selectedResult?.label,
                        form.selectedResult?.identityId?.toHex(),
                        form.idText,
                        form.accountLabel,
                        form.sendPrivately,
                        form.isChecking,
                        form.ownerToConfirm?.username,
                        form.ownerToConfirm?.identityIdHex,
                        form.submittedTo,
                        form.submittedFromQr,
                        form.collision?.recipient?.toHex(),
                        form.collision?.route?.name,
                        form.collision?.sendPrivately,
                        form.collision?.accountLabel,
                        form.collision?.dpnsLabel,
                    )
                }
            },
            restore = { saved ->
                val values = (saved as List<*>).iterator()
                fun text() = values.next() as String?
                fun flag() = values.next() as Boolean? ?: false
                AddContactForm().apply {
                    mode = AddMode.valueOf(text()!!)
                    searchText = text()!!
                    selectedResult = both(text(), text()) { label, id -> DpnsSearchResult(label, id.hexToBytes()) }
                    idText = text()!!
                    accountLabel = text()!!
                    sendPrivately = flag()
                    isChecking = flag()
                    ownerToConfirm = both(text(), text(), ::ScannedOwner)
                    submittedTo = text()
                    submittedFromQr = flag()
                    val recipient = text()
                    val route = text()
                    val isPrivate = flag()
                    val label = text()
                    val dpnsLabel = text()
                    collision = both(recipient, route) { id, name ->
                        ContactRequestSubmission(
                            recipient = id.hexToBytes(),
                            route = Dashpay.ContactRequestRoute.valueOf(name),
                            sendPrivately = isPrivate,
                            accountLabel = label,
                            dpnsLabel = dpnsLabel,
                        )
                    }
                }
            },
        )

        private fun <T> both(first: String?, second: String?, make: (String, String) -> T): T? =
            if (first != null && second != null) make(first, second) else null
    }
}

@Composable
internal fun rememberAddContactForm(): AddContactForm = rememberSaveable(saver = AddContactForm.Saver) { AddContactForm() }
