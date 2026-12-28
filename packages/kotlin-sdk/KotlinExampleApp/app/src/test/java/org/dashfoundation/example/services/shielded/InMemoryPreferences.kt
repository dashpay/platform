package org.dashfoundation.example.services.shielded

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.flow
import java.io.IOException

/** What the device keeps, for a test that builds the app's parts anew on it. */
class InMemoryPreferences : DataStore<Preferences> {
    private val stored = MutableStateFlow(emptyPreferences())

    var readError: IOException? = null
    var writeError: IOException? = null

    val names: Set<String> get() = stored.value.asMap().keys.mapTo(mutableSetOf()) { it.name }

    override val data: Flow<Preferences> = flow {
        readError?.let { throw it }
        emitAll(stored)
    }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
        writeError?.let { throw it }
        return transform(stored.value).also { stored.value = it }
    }
}
