package org.dashfoundation.example.services.shielded

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * MIGRATION, to be removed one release after the wallet took over the hold
 * (https://github.com/dashpay/platform/issues/8115).
 *
 * Earlier versions of this app held a wallet after a shielded transfer that
 * may have been sent by a record of their own in the preferences, under
 * `shielded_transfer.<wallet id hex>`. The wallet holds itself now. A record
 * that an update finds keeps holding its wallet until the wallet's own hold
 * was read once ([walletAnswered]): from then on the wallet holds whatever is
 * still open, and the record is removed. Nothing here writes a new record, and
 * nothing else ends one.
 *
 * Only the names of the records are read. One whose content does not read
 * holds its wallet as any other.
 */
class LegacyShieldedTransferHolds(
    private val scope: CoroutineScope,
    private val dataStore: DataStore<Preferences>,
) {

    private val _wallets = MutableStateFlow<Set<String>?>(null)

    /**
     * The wallets (lowercase hex id) that a record of an earlier version
     * still holds. Null until the records are read: every wallet is held
     * until then ([holdOf]).
     */
    val wallets: StateFlow<Set<String>?> = _wallets.asStateFlow()

    private val _readFailure = MutableStateFlow<String?>(null)

    /** Why the records could not be read. Null once they are, and while nobody knows. */
    val readFailure: StateFlow<String?> = _readFailure.asStateFlow()

    /** One read at a time, so that one which fails late says nothing after another succeeded. */
    private val reading = Mutex()

    init {
        read()
    }

    /** Reads the records an earlier version left. Again after a [readFailure], and never twice. */
    fun read() {
        scope.launch { reading.withLock { readLocked() } }
    }

    private suspend fun readLocked() {
        if (_wallets.value != null) return
        try {
            _wallets.value = dataStore.data.first().asMap().keys
                .filter { it.name.startsWith(KEY_PREFIX) }
                .mapTo(mutableSetOf()) { it.name.removePrefix(KEY_PREFIX) }
            _readFailure.value = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            _readFailure.value = e.message ?: e.javaClass.simpleName
        }
    }

    /**
     * The wallet's own hold of [walletIdHex] was read. Its record of an
     * earlier version is removed, and holds until that is done: where the
     * records cannot be read or the removal fails, the next read of the
     * wallet's hold tries again.
     */
    suspend fun walletAnswered(walletIdHex: String) {
        reading.withLock {
            // The wallet can answer before the records were read.
            readLocked()
            if (_wallets.value?.contains(walletIdHex) != true) return
            try {
                dataStore.edit { it.remove(stringPreferencesKey(KEY_PREFIX + walletIdHex)) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                // Still held: the form says so and reads again.
                return
            }
            _wallets.update { it?.minus(walletIdHex) }
        }
    }

    /** What a record of an earlier version still does to one wallet. */
    sealed interface Hold {
        /** Whether the wallet sends no shielded transfer for it. Only [None] does not hold. */
        val isOn: Boolean get() = this != None

        data object None : Hold

        /** The records are being read. */
        data object Reading : Hold

        /** A record holds the wallet until its own hold is read. */
        data object Record : Hold

        /** The records could not be read, so every wallet is held. */
        data class NotRead(val failure: String) : Hold
    }

    companion object {
        const val KEY_PREFIX = "shielded_transfer."

        /** What [wallets], read or not ([readFailure]), do to [walletIdHex]. Not read is held. */
        fun holdOf(wallets: Set<String>?, readFailure: String?, walletIdHex: String): Hold = when {
            wallets == null -> readFailure?.let(Hold::NotRead) ?: Hold.Reading
            walletIdHex in wallets -> Hold.Record
            else -> Hold.None
        }
    }
}
