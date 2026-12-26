package org.dashfoundation.example.state

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * The Sync tab's "Stream platform addresses" preference: off until turned on, and kept across
 * a relaunch, since the wallet manager's own setting starts off on every launch and the app
 * applies this one to each manager it builds. No SDK is built, so nothing native is touched.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class AppStateStreamPlatformAddressesTest {

    @get:Rule
    val temporaryFolder = TemporaryFolder()

    @Test
    fun shouldStartWithStreamingOff() = runTest {
        val session = newSession(File(temporaryFolder.root, "app.preferences_pb"))
        try {
            session.appState.restorePreferences()
            assertEquals(false, session.appState.streamPlatformAddresses.value)
        } finally {
            session.close()
        }
    }

    @Test
    fun shouldRestoreTheStreamPreferenceAfterARelaunch() = runTest {
        val file = File(temporaryFolder.root, "app.preferences_pb")
        val first = newSession(file)
        first.appState.setStreamPlatformAddresses(true)
        assertEquals(true, first.appState.streamPlatformAddresses.value)
        advanceUntilIdle()
        first.close()

        val relaunched = newSession(file)
        try {
            relaunched.appState.restorePreferences()
            assertEquals(true, relaunched.appState.streamPlatformAddresses.value)

            relaunched.appState.setStreamPlatformAddresses(false)
            advanceUntilIdle()
        } finally {
            relaunched.close()
        }

        val again = newSession(file)
        try {
            again.appState.restorePreferences()
            assertEquals(false, again.appState.streamPlatformAddresses.value)
        } finally {
            again.close()
        }
    }

    private fun TestScope.newSession(file: File): Session {
        val job = SupervisorJob()
        val scope = CoroutineScope(job + StandardTestDispatcher(testScheduler))
        val dataStore = PreferenceDataStoreFactory.create(scope = scope, produceFile = { file })
        val appState = AppState(
            dataStore,
            scope,
            devnetQuorumBaseUrl = { "https://quorums.$it.networks.dash.org" },
        )
        return Session(appState, dataStore, job)
    }

    private class Session(
        val appState: AppState,
        val dataStore: DataStore<Preferences>,
        val job: Job,
    ) {
        suspend fun close() {
            job.cancelAndJoin()
        }
    }
}
