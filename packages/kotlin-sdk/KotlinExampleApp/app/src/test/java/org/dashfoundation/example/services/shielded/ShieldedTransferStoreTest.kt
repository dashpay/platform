package org.dashfoundation.example.services.shielded

import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.runBlocking
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator.Transfer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ShieldedTransferStoreTest {

    @get:Rule
    val folder = TemporaryFolder()

    private val toBob = Transfer("bob", "tdash1z", amount = 5, startedAtMillis = 1)
    private val toAddress = Transfer(null, "tdash1y", amount = Long.MAX_VALUE, startedAtMillis = 2)

    /** Each call opens the file as a new process does. */
    private fun <T> onDevice(block: suspend (ShieldedTransferStore) -> T): T = runBlocking {
        val job = Job()
        val file = folder.root.resolve("example_prefs.preferences_pb")
        val dataStore = PreferenceDataStoreFactory.create(scope = CoroutineScope(Dispatchers.IO + job)) { file }
        try {
            block(ShieldedTransferStore(dataStore))
        } finally {
            job.cancelAndJoin()
        }
    }

    @Test
    fun `should keep the transfer of each wallet on the device until it is removed`() {
        onDevice { it.put("aa", toBob) }
        onDevice { it.put("bb", toAddress) }
        assertEquals(mapOf("aa" to toBob, "bb" to toAddress), onDevice { it.transfers() })

        onDevice { it.remove("aa", toBob) }
        assertEquals(mapOf("bb" to toAddress), onDevice { it.transfers() })
    }

    /** The removal of one that is over can come after the next one was stored. */
    @Test
    fun `should not remove a later transfer of the wallet`() {
        val later = toBob.copy(startedAtMillis = 3)
        onDevice { it.put("aa", later) }
        onDevice { it.remove("aa", toBob) }
        assertEquals(mapOf("aa" to later), onDevice { it.transfers() })
    }

    @Test
    fun `should not pass over a record that it cannot read`() = runBlocking<Unit> {
        val preferences = InMemoryPreferences()
        val store = ShieldedTransferStore(preferences)
        store.put("aa", toBob)
        val key = stringPreferencesKey(preferences.names.single())
        preferences.edit { it[key] = "{}" }
        assertThrows(Exception::class.java) { runBlocking { store.transfers() } }
    }
}
