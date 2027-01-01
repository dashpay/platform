package org.dashfoundation.example.services.transitions

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.flow.first
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/**
 * A signed app transition whose end is not known, kept until it is: what a
 * relaunch needs to submit the very same bytes again. It holds no key.
 */
@Serializable
data class StoredAppTransition(
    val signedHex: String,
    val transactionIdHex: String,
    /** The wallet it was reviewed and signed with. */
    val walletIdHex: String,
    val ownerIdHex: String,
    val kindName: String,
    /** Whether the wallet's own copy of the identity changes once it is confirmed. */
    val updatesIdentity: Boolean,
    /** Set before the first submission, so a process that dies during it leaves it set. */
    val mayHaveBeenSent: Boolean = false,
)

/** Keeps one [StoredAppTransition] per network. */
class SignedAppTransitionStore(private val dataStore: DataStore<Preferences>) {

    /** Throws when the record cannot be read: reading it as absent would hide an unfinished one. */
    suspend fun load(networkRaw: Int): StoredAppTransition? =
        dataStore.data.first()[key(networkRaw)]?.let { Json.decodeFromString(StoredAppTransition.serializer(), it) }

    /** Throws when it cannot be written, so nothing is submitted without it. */
    suspend fun save(networkRaw: Int, transition: StoredAppTransition) {
        dataStore.edit { it[key(networkRaw)] = Json.encodeToString(StoredAppTransition.serializer(), transition) }
    }

    suspend fun remove(networkRaw: Int) {
        dataStore.edit { it.remove(key(networkRaw)) }
    }

    private fun key(networkRaw: Int) = stringPreferencesKey("signed_app_transition.$networkRaw")
}
