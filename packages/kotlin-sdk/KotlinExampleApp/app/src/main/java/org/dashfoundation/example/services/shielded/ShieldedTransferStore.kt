package org.dashfoundation.example.services.shielded

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.Json
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.Transfer

/**
 * The shielded transfer of each wallet (lowercase hex id) that was started and is
 * not over for the user, kept past the app's process: what
 * [ShieldedTransferCoordinator] holds a wallet by after a start.
 *
 * The app's own record, as the wallet has none that fits. What it holds of the
 * balance is for every kind of payment and goes once that is settled, and it knows
 * nothing of a release.
 */
class ShieldedTransferStore(private val dataStore: DataStore<Preferences>) {

    /** Throws where one cannot be read: an empty answer would hide a hold. */
    suspend fun transfers(): Map<String, Transfer> = dataStore.data.first().asMap()
        .filterKeys { it.name.startsWith(KEY_PREFIX) }
        .entries.associate { (key, record) ->
            key.name.removePrefix(KEY_PREFIX) to Json.decodeFromString<Transfer>(record as String)
        }

    /** [transfer] is on the disk when this returns. */
    suspend fun put(walletIdHex: String, transfer: Transfer) {
        dataStore.edit { it[key(walletIdHex)] = Json.encodeToString(transfer) }
    }

    /** Removes [transfer], and not a later one of the wallet. */
    suspend fun remove(walletIdHex: String, transfer: Transfer) {
        dataStore.edit {
            val key = key(walletIdHex)
            if (it[key] == Json.encodeToString(transfer)) it.remove(key)
        }
    }

    private fun key(walletIdHex: String) = stringPreferencesKey(KEY_PREFIX + walletIdHex)

    private companion object {
        const val KEY_PREFIX = "shielded_transfer."
    }
}
