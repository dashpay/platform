package org.dashfoundation.example.services.holds

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.flow.first

/**
 * The paid requests of one [scope] whose outcome this device does not know,
 * each by its place: the subject it was sent for. Kept on the device, so
 * leaving the screen or ending the app does not offer the same request again.
 *
 * A place is held before its request leaves ([begin]) and freed when the
 * outcome is known or the user confirmed a release ([end]). It holds text to
 * show and no key, and nothing is sent again from it.
 */
class RequestHolds(private val dataStore: DataStore<Preferences>, scope: String) {
    private val prefix = "request_hold.$scope."

    /** Why each held place is held. */
    suspend fun all(): Map<String, String> = dataStore.data.first().asMap().entries
        .filter { it.key.name.startsWith(prefix) }
        .associate { it.key.name.removePrefix(prefix) to it.value.toString() }

    /**
     * Hold [place] for a request about to be sent. Returns why it is held
     * already, in which case nothing may be sent, or null. Throws when it
     * cannot be recorded, and then nothing may be sent either.
     */
    suspend fun begin(place: String): String? {
        var earlier: String? = null
        dataStore.edit {
            earlier = it[key(place)]
            if (earlier == null) it[key(place)] = UNKNOWN_OUTCOME
        }
        return earlier
    }

    /** The request of [place] may have gone through: [why] is shown until it is released. */
    suspend fun keep(place: String, why: String) {
        dataStore.edit { it[key(place)] = why }
    }

    suspend fun end(place: String) {
        dataStore.edit { it.remove(key(place)) }
    }

    private fun key(place: String) = stringPreferencesKey(prefix + place)

    companion object {
        /** Why a place is held whose request was cut off before its answer arrived. */
        const val UNKNOWN_OUTCOME =
            "An earlier request may have gone through: its answer never arrived. Do not submit it again until " +
                "you know its outcome."
    }
}
