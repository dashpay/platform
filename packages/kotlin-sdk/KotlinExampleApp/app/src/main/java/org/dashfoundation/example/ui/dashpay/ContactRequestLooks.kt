package org.dashfoundation.example.ui.dashpay

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import java.util.UUID
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Request
import org.dashfoundation.example.ui.dashpay.ContactRequestCoordinator.Way

/**
 * The looks before a send or an accept, for as long as the app runs. A look finds
 * out how a contact is reached and sends nothing itself. It runs in its screen, and
 * the screen's state is saved when the user leaves the app. A look goes on after
 * that and can lead to a send, so what a screen finds saved does not say how the look
 * ended. This does. Of one that it does not know, the app was closed since, and
 * nobody can say. Used on the main thread only.
 */
internal class ContactRequestLooks {

    class Look(val id: String) {
        internal var job: Job? = null

        /** Whom it went on to send to (lowercase hex id), null while it sent nothing. */
        internal var sendsTo: String? = null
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
 * the [request] it can lead to.
 */
internal data class SavedLook(val id: String, val contactIdHex: String?, val request: Request)

/**
 * The looks of one screen, kept when Android makes it anew: those that run here, and
 * those that ran when the screen before was saved, until it is known what became of
 * them ([cameBack]).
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

    /** The user goes on with [contactIdHex], or on a form that is about one contact at a time with anybody (null). */
    fun seen(contactIdHex: String? = null) {
        stopped = if (contactIdHex == null) emptySet() else stopped - contactIdHex - UNKNOWN_CONTACT
    }

    private fun end(id: String) {
        looks = looks.filterNot { it.id == id }
        running = running - id
    }

    /**
     * For a screen that shows again: what became of the looks of the one before. Those that are
     * known to have sent nothing are [stopped]. One that is not known may have led to a request
     * that nobody saw. The wallet knows of one of the two private kinds, as it saved the payment
     * first, and its answer says so. For a public one that is told
     * ([ContactRequestCoordinator.interrupted]).
     */
    fun cameBack(all: ContactRequestLooks, coordinator: ContactRequestCoordinator, identityIdHex: String) {
        for (saved in looks.filterNot { it.id in running }) {
            val look = all.of(saved.id)
            val contact = look?.sendsTo ?: saved.contactIdHex ?: UNKNOWN_CONTACT
            if (all.hasSentNothing(saved.id)) {
                stopped = stopped + contact
            } else if (saved.request.way == Way.PUBLIC) {
                // Nothing where it runs, or ended, outside the screens, which say so.
                coordinator.interrupted(Key(identityIdHex, contact), saved.request)
            }
            end(saved.id)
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
