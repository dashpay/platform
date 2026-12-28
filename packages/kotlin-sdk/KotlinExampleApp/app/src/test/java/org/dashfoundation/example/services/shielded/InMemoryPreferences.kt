package org.dashfoundation.example.services.shielded

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow

/** What the device keeps, for a test that builds the app's parts anew on it. */
class InMemoryPreferences : DataStore<Preferences> {
    private val stored = MutableStateFlow(emptyPreferences())

    var readError: Throwable? = null
    var writeError: Throwable? = null

    /** Runs in each read, which can wait here while another one is made. */
    var beforeRead: suspend () -> Unit = {}

    val names: Set<String> get() = stored.value.asMap().keys.mapTo(mutableSetOf()) { it.name }

    override val data: Flow<Preferences> = flow {
        beforeRead()
        readError?.let { throw it }
        emitAll(stored)
    }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
        writeError?.let { throw it }
        return transform(stored.value).also { stored.value = it }
    }
}
