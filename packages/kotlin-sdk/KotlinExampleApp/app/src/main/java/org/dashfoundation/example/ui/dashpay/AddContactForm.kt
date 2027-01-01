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
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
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

/** The owner of the scanned contact [code], which has a key in it: [toString] leaves it out. */
internal data class ScannedOwner(val username: String, val identityIdHex: String, val code: String) {
    override fun toString(): String = "ScannedOwner(username=$username, identityIdHex=$identityIdHex)"
}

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
     * The user does not want this contact to pay them at a shielded address. Counts for the two
     * older kinds only, as [sendPrivately]: a request through a key exchange always gives one.
     */
    var noShieldedAddress by mutableStateOf(false)

    /**
     * The owner of a scanned code while the user is asked whether to send, and
     * pay for, a request through a key exchange to them.
     */
    var ownerToConfirm by mutableStateOf<ScannedOwner?>(null)

    /** The submission the collision dialog asks about, as fixed at the tap. */
    var collision by mutableStateOf<ContactRequestSubmission?>(null)

    /**
     * The contact (lower hex) the form's last request is for.
     * [ContactRequestCoordinator] has the request itself.
     */
    var submittedTo by mutableStateOf<String?>(null)
        private set

    /** Whether that one was for the owner of a scanned code. */
    var submittedFromQr by mutableStateOf(false)
        private set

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
     * Send was tapped: looks whether the recipient of [submission] sent a request
     * that waits ([theirRequestWaits]), then asks ([collision]) or [send]s. Where it
     * waits, [repliesPrivately] says whether the wallet answers it privately, so that the
     * question can say what it costs. Nothing goes out past that look: one that failed, or
     * that ended with its screen, sends nothing. Returns why it failed, null when it did
     * not.
     */
    suspend fun submit(
        submission: ContactRequestSubmission,
        theirRequestWaits: suspend () -> Boolean,
        repliesPrivately: suspend () -> Boolean,
        send: suspend (ContactRequestSubmission) -> Unit,
    ): String? {
        val answer = try {
            if (theirRequestWaits()) submission.answering(privately = repliesPrivately()) else null
        } catch (e: Exception) {
            currentCoroutineContext().ensureActive()
            return "It could not be read whether this contact sent you a request, so nothing was sent. " +
                "Try again. ${errorMessageWithCode(e).orEmpty()}"
        }
        currentCoroutineContext().ensureActive()
        if (answer != null) collision = answer else send(submission)
        return null
    }

    fun submitted(contactIdHex: String, fromQr: Boolean) {
        submittedTo = contactIdHex
        submittedFromQr = fromQr
    }

    companion object {
        /**
         * [codes] keeps the code of [ownerToConfirm], by its owner, for as long as the app runs.
         * It has a key in it, so what Android saves leaves it out: once the app was closed the
         * question is gone, and the code has to be scanned again.
         */
        fun saver(codes: MutableMap<String, String>): Saver<AddContactForm, Any> = Saver(
            save = { form ->
                form.ownerToConfirm?.let { codes[it.identityIdHex] = it.code }
                arrayListOf<Any?>(
                    form.mode.name,
                    form.searchText,
                    form.selectedResult?.label,
                    form.selectedResult?.identityId?.toHex(),
                    form.idText,
                    form.accountLabel,
                    form.sendPrivately,
                    form.noShieldedAddress,
                    form.ownerToConfirm?.username,
                    form.ownerToConfirm?.identityIdHex,
                    form.submittedTo,
                    form.submittedFromQr,
                    form.collision?.recipient?.toHex(),
                    form.collision?.route?.name,
                    form.collision?.sendPrivately,
                    form.collision?.let { it.shieldedAddress == ShieldedAddressChoice.LEAVE_OUT },
                    form.collision?.accountLabel,
                    form.collision?.dpnsLabel,
                    form.collision?.repliesPrivately,
                )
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
                    noShieldedAddress = flag()
                    ownerToConfirm = both(text(), text()) { username, id ->
                        codes.remove(id)?.let { ScannedOwner(username, id, it) }
                    }
                    submittedTo = text()
                    submittedFromQr = flag()
                    val recipient = text()
                    val route = text()
                    val isPrivate = flag()
                    val collisionShieldedAddress = shieldedAddressChoice(leavesOut = flag())
                    val label = text()
                    val dpnsLabel = text()
                    val repliesPrivately = flag()
                    collision = both(recipient, route) { id, name ->
                        ContactRequestSubmission(
                            recipient = id.hexToBytes(),
                            route = Dashpay.ContactRequestRoute.valueOf(name),
                            sendPrivately = isPrivate,
                            accountLabel = label,
                            dpnsLabel = dpnsLabel,
                            repliesPrivately = repliesPrivately,
                            shieldedAddress = collisionShieldedAddress,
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
internal fun rememberAddContactForm(codes: MutableMap<String, String>): AddContactForm =
    rememberSaveable(saver = AddContactForm.saver(codes)) { AddContactForm() }
