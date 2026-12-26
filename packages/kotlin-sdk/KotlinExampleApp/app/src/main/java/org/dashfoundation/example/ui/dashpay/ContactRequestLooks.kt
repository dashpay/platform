package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import java.util.UUID
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * The looks before a send or an accept, for as long as the app runs. A look finds
 * out how a contact is reached and sends nothing itself. It runs in its screen, and
 * the screen's state is saved when the user leaves the app. A look goes on after
 * that and can lead to a send, so what a screen finds saved does not say how the look
 * ended. This does. Of one that it does not know, the app was closed since, and
 * nobody can say. The same for a request that was started ([goneOut]). Used on the main
 * thread only.
 */
internal class ContactRequestLooks {

    class Look(val id: String) {
        internal var job: Job? = null

        /** Whom it went on to send to (lowercase hex id), null while it sent nothing. */
        internal var sendsTo: String? = null

        /** Its request was started, so [ContactRequestCoordinator] says how it stands, or it is over. */
        internal var isStarted = false
    }

    private val looks = mutableMapOf<String, Look>()

    fun start(scope: CoroutineScope, onStart: (Look) -> Unit, run: suspend (Look) -> Unit) {
        val look = Look(UUID.randomUUID().toString())
        looks[look.id] = look
        val job = scope.launch(start = CoroutineStart.LAZY) { run(look) }
        look.job = job
        onStart(look)
        job.start()
    }

    /** For a request to [contactIdHex] that was started, past a look or from a dialog that asked before it. */
    fun goneOut(contactIdHex: String): Look = Look(UUID.randomUUID().toString()).also {
        it.sendsTo = contactIdHex
        it.isStarted = true
        looks[it.id] = it
    }

    fun of(id: String): Look? = looks[id]

    /**
     * Whether the look [id] is known to be over with nothing sent: it ended, or its
     * screen ended it. From then on it can send nothing any more, also where a read of
     * it still runs.
     */
    fun hasSentNothing(id: String): Boolean = of(id)?.let { it.sendsTo == null && it.job?.isActive == false } == true
}

/**
 * A look as a screen saves it: whom it is about, null while that is found out, and
 * the [request] it can lead to. Or that request, until it has ended.
 */
internal data class SavedLook(val id: String, val contactIdHex: String?, val request: Request)

/**
 * The looks of one screen, kept when Android makes it anew: those that run here, and
 * those that ran when the screen before was saved, until it is known what became of
 * them ([cameBack]). And the requests it started, until they have ended ([sending]).
 */
@Stable
internal class SavedLooks(saved: List<SavedLook> = emptyList(), stopped: Set<String> = emptySet()) {
    private var looks by mutableStateOf(saved)

    /** The ids of the ones that run here. */
    private var running by mutableStateOf(emptySet<String>())

    /**
     * The contacts (lowercase hex ids, or [UNKNOWN_CONTACT]) whose look ended with its
     * screen, with nothing sent ([STOPPED_WITH_SCREEN_MESSAGE]). Said until the user
     * goes on ([seen]), also by a screen that is made anew once more.
     */
    var stopped by mutableStateOf(stopped)
        private set

    val isRunning: Boolean get() = running.isNotEmpty()

    /** The contacts that are looked at here. */
    val runningContacts: Set<String>
        get() = looks.filter { it.id in running }.mapNotNullTo(mutableSetOf()) { it.contactIdHex }

    /**
     * Runs [look] in [scope], which ends with the screen. One that ended so stays
     * saved, for the next screen to say.
     */
    fun start(
        all: ContactRequestLooks,
        scope: CoroutineScope,
        contactIdHex: String?,
        request: Request,
        look: suspend (ContactRequestLooks.Look) -> Unit,
    ) {
        seen(contactIdHex)
        all.start(
            scope,
            onStart = {
                looks = looks + SavedLook(it.id, contactIdHex, request)
                running = running + it.id
            },
        ) {
            try {
                look(it)
            } finally {
                if (coroutineContext.isActive) end(it.id)
            }
        }
    }

    /** Whom [look] is about, once it found that out. */
    fun isAbout(look: ContactRequestLooks.Look, contactIdHex: String) {
        looks = looks.map { if (it.id == look.id) it.copy(contactIdHex = contactIdHex) else it }
    }

    /** To call right before [look] goes on to what can send to [contactIdHex]. */
    fun sends(look: ContactRequestLooks.Look, contactIdHex: String) {
        look.sendsTo = contactIdHex
        end(look.id)
    }

    /**
     * Starts [request] of [key] with [start], which says whether it did. It runs outside
     * the screen, and ends with an app that the system closes. So it stays saved until
     * [coordinator] says that it has ended: a screen that comes back then does not offer
     * the same again. To call for each request that the screen starts.
     */
    fun sending(
        all: ContactRequestLooks,
        scope: CoroutineScope,
        coordinator: ContactRequestCoordinator,
        key: Key,
        request: Request,
        start: () -> Boolean,
    ): Boolean {
        if (!start()) return false
        val id = all.goneOut(key.contactIdHex).id
        looks = looks + SavedLook(id, key.contactIdHex, request)
        scope.launch { keepUntilOver(mapOf(id to key), coordinator) }
        return true
    }

    /** The user goes on with [contactIdHex], or on a form that is about one contact at a time with anybody (null). */
    fun seen(contactIdHex: String? = null) {
        stopped = if (contactIdHex == null) emptySet() else stopped - contactIdHex - UNKNOWN_CONTACT
    }

    private fun end(id: String) {
        looks = looks.filterNot { it.id == id }
        running = running - id
    }

    /**
     * For a screen that shows again: what became of the looks of the one before. Those
     * that are known to have sent nothing are [stopped]. One that is not known may have
     * led to a request that nobody saw: its contact waits until all requests were read
     * ([ContactRequestCoordinator.State.unseen]), and it stays saved until then. So does a
     * request that still runs, until it has ended.
     */
    suspend fun cameBack(all: ContactRequestLooks, coordinator: ContactRequestCoordinator, identityIdHex: String) {
        val kept = mutableMapOf<String, Key>()
        for (saved in looks.filterNot { it.id in running }) {
            val look = all.of(saved.id)
            val key = Key(identityIdHex, look?.sendsTo ?: saved.contactIdHex ?: UNKNOWN_CONTACT)
            val now = coordinator.state.value
            when {
                all.hasSentNothing(saved.id) -> {
                    end(saved.id)
                    stopped = stopped + key.contactIdHex
                }
                // It runs, or ended, outside the screens, which say so.
                look != null && (look.isStarted || key in now.running || key in now.ended) -> kept[saved.id] = key
                else -> {
                    coordinator.mayHaveSent(key, saved.request)
                    kept[saved.id] = key
                }
            }
        }
        keepUntilOver(kept, coordinator)
    }

    /** Keeps the [saved] ones (id to pair) while the request of the pair runs, or may have gone out unseen. */
    private suspend fun keepUntilOver(saved: Map<String, Key>, coordinator: ContactRequestCoordinator) {
        val left = saved.toMutableMap()
        coordinator.state.first { state ->
            left.filterValues { it !in state.unseen && it !in state.running }.keys.toList().forEach {
                left -= it
                end(it)
            }
            left.isEmpty()
        }
    }

    companion object {
        val Saver: Saver<SavedLooks, Any> = Saver(
            save = { saved ->
                val looks = saved.looks.flatMapTo(arrayListOf()) {
                    listOf(it.id, it.contactIdHex, it.request.kind.name, it.request.contactName, it.request.way.name)
                }
                arrayListOf(looks, ArrayList(saved.stopped))
            },
            restore = { values ->
                val (looks, stopped) = (values as List<*>).map { list -> (list as List<*>).map { it as String? } }
                SavedLooks(
                    looks.chunked(5) { (id, contact, kind, name, way) ->
                        val request = Request(Kind.valueOf(kind!!), name!!, Way.valueOf(way!!))
                        SavedLook(id!!, contact, request)
                    },
                    stopped.filterNotNullTo(mutableSetOf()),
                )
            },
        )
    }
}

@Composable
internal fun rememberSavedLooks(): SavedLooks = rememberSaveable(saver = SavedLooks.Saver) { SavedLooks() }

/** In place of a contact's id: whom the look was about was not known when it was saved. */
internal const val UNKNOWN_CONTACT = ""

/** For a request that nobody saw go out, or not ([ContactRequestCoordinator.State.unseen]). */
internal val Request.mayHaveBeenSentMessage: String
    get() {
        val what = if (kind == Kind.REPLY) "reply" else "request"
        return "The app was closed while your $what to $contactName was being prepared, so it may have been sent. " +
            "Sync requests to check before you try again."
    }

/** The [mayHaveBeenSentMessage]s for [identityIdHex], but of the contacts in [except], whose own note says it. */
internal fun ContactRequestCoordinator.State.unseenMessages(
    identityIdHex: String,
    except: Set<String> = emptySet(),
): List<String> = unseen.filterKeys { it.identityIdHex == identityIdHex && it.contactIdHex !in except }
    .values.map { it.mayHaveBeenSentMessage }

/**
 * Asks the wallet about the requests of [identityIdHex] that nobody saw go out. One
 * that it has ([isSent]) was. Else the contact is free once all requests were read
 * ([hasReadAll]) and the wallet does not hold it ([isHeld]). So is it for a first request
 * of an older type, which can follow another: that the contact has one does not say
 * which. Both give null where the wallet could not be asked, which ends nothing.
 */
internal suspend fun ContactRequestCoordinator.settleUnseen(
    identityIdHex: String,
    hasReadAll: Boolean,
    isSent: suspend (contactId: ByteArray, request: Request) -> Boolean?,
    isHeld: suspend (contactId: ByteArray) -> Boolean?,
) {
    for ((key, request) in state.value.unseen.filterKeys { it.identityIdHex == identityIdHex }) {
        if (key.contactIdHex == UNKNOWN_CONTACT) {
            // The lists, and the wallet's hold on whomever the user picks next, say the rest.
            if (hasReadAll) unseenSettled(key, hasLanded = false)
            continue
        }
        val contactId = key.contactIdHex.hexToBytes()
        val hasLanded = isSent(contactId, request) ?: continue
        val mayBeEarlier = request.way != Way.KEY_EXCHANGE && request.kind == Kind.FIRST
        if ((hasLanded && !mayBeEarlier) || (hasReadAll && isHeld(contactId) == false)) {
            unseenSettled(key, hasLanded, mayBeEarlier)
        }
    }
}

/** [settleUnseen] with what [wallet] says. */
internal suspend fun ContactRequestCoordinator.settleUnseen(
    identityId: ByteArray,
    hasReadAll: Boolean,
    wallet: ManagedPlatformWallet?,
    manager: PlatformWalletManager?,
) = settleUnseen(
    identityId.toHex(),
    hasReadAll,
    isSent = { contactId, request ->
        if (request.way == Way.KEY_EXCHANGE) {
            sentThroughKeyExchange(manager, wallet, identityId, contactId)
        } else {
            isInOurLists(wallet, identityId, contactId)
        }
    },
    isHeld = { contactRequestHolds(wallet, identityId, listOf(it))?.isKnownToHold(it.toHex()) },
)

/** That requests may have been sent, where no note of their contact says it, with the sync that tells. */
@Composable
internal fun UnseenRequestNotes(messages: List<String>, isSyncing: Boolean, onSync: () -> Unit) {
    if (messages.isEmpty()) return
    Column(rememberAnswerInView(messages.joinToString("\n"))) {
        messages.forEach {
            Text(
                it,
                style = MaterialTheme.typography.bodySmall,
                // As where the wallet says that one may be paid for.
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("dashpay.unseenRequest"),
            )
        }
        TextButton(
            onClick = onSync,
            enabled = !isSyncing,
            modifier = Modifier.testTag("dashpay.unseenRequest.sync"),
        ) { Text(if (isSyncing) "Syncing requests…" else "Sync requests") }
    }
}
