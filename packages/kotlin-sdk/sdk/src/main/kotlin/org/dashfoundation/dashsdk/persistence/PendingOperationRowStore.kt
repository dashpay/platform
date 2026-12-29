package org.dashfoundation.dashsdk.persistence

import android.util.Log
import androidx.room.withTransaction
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.ExecutorCoroutineDispatcher
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.NativePendingOperationStoreBridge
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingOperationGateEntity
import java.io.File
import java.io.FileInputStream
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.locks.ReentrantReadWriteLock
import kotlin.concurrent.read
import kotlin.concurrent.write

/**
 * Where Rust keeps the wallet's pending operations on Android: Room, in the
 * tables of [PendingOperationEntity] and [PendingOperationGateEntity]. Port
 * of `PendingOperationRowStore` in
 * `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PendingOperationRowStore.swift`.
 *
 * The store decides nothing. Rust decides what a row is and when it is
 * written; the two lookups in [onInsert] are the ones Rust asks the host to
 * make in one step with the insert, and `body` is never read here.
 *
 * ## Durability
 *
 * A row is committed before a callback returns, so it survives a killed
 * process and a crash. After each committed write a sync of the write-ahead
 * log is requested; power loss was not measured. A failed sync is logged
 * and counted and does not fail the save: the row is committed already, and
 * answering "failed" for an insert would leave a row whose id Rust never
 * received, holding its keys until the next start.
 *
 * ## Threading and locks
 *
 * Each callback runs under [runBlocking] on the store's own single thread
 * and inside one transaction. The store takes no wallet lock and does not
 * run on the persistence handler's thread, so a callback can only wait for
 * SQLite's writer.
 *
 * ## Life cycle
 *
 * Built, then active, then retired. Only an active store answers: Rust
 * calls a store it was given once its manager exists, and [activate] runs
 * only after that manager was created, because a manager that is refused
 * (a second one on the same SDK) must not take the rows from the live one.
 * A retired store throws from every callback: a native worker that outlived
 * its manager must not write into rows another manager now uses. [retire]
 * returns only once the calls it found running have ended.
 *
 * One store answers for a database file and network in this process, however
 * many [DashDatabase] objects were opened on that file: Rust needs a
 * network's rows to have one manager.
 *
 * @param dispatcher confines the callbacks; null creates an owned
 *   single-thread one that [retire] shuts down. Tests inject their own.
 */
internal class PendingOperationRowStore(
    private val database: DashDatabase,
    network: Network,
    dispatcher: CoroutineDispatcher? = null,
) : NativePendingOperationStoreBridge() {

    private val networkRaw: Int = network.ffiValue

    private val ownedDispatcher: ExecutorCoroutineDispatcher? =
        if (dispatcher == null) {
            Executors.newSingleThreadExecutor { r -> Thread(r, "dash-pending-operations") }
                .asCoroutineDispatcher()
        } else {
            null
        }

    private val dispatcher: CoroutineDispatcher = dispatcher ?: ownedDispatcher!!

    private enum class State { BUILT, ACTIVE, RETIRED }

    @Volatile
    private var state: State = State.BUILT

    /** Held shared by each callback for its whole run, and exclusively by [retire] to wait for them. */
    private val admission = ReentrantReadWriteLock()

    /** The `-wal` file to sync, resolved on the first write; null when there is none to sync. */
    private var walFile: File? = null
    private var walFileResolved = false

    private val walSyncs = AtomicLong(0)
    private val failedWalSyncs = AtomicLong(0)

    /** How many syncs of the write-ahead log were made. */
    internal val walSyncCount: Long get() = walSyncs.get()

    /** How many syncs of the write-ahead log failed. */
    internal val failedWalSyncCount: Long get() = failedWalSyncs.get()

    /** Whether Rust's calls are answered. */
    internal val isActive: Boolean get() = state == State.ACTIVE

    /**
     * Start answering Rust, once the store that answered for this database
     * file and network until now is retired and its running calls have
     * ended. Call only once the manager that was given this store exists.
     */
    internal fun activate() {
        synchronized(owners) {
            check(state == State.BUILT) { "a pending operation store is activated once" }
            val key = OwnerKey(databaseIdentity(database), networkRaw)
            owners[key]?.retire()
            ownerKey = key
            state = State.ACTIVE
            owners[key] = this
        }
    }

    /**
     * Stop answering Rust for good, wait for the calls that are running, and
     * shut the owned thread down. Safe to call more than once, and on a
     * store that was never activated. Not to be called from a callback.
     */
    internal fun retire() {
        synchronized(owners) {
            state = State.RETIRED
            ownerKey?.let { key -> if (owners[key] === this) owners.remove(key) }
        }
        // A call admitted before the state changed ends first: it finishes
        // the transaction it is in and its log sync, or, if it had not
        // started one yet, writes nothing. One that arrives now is refused.
        admission.write { }
        ownedDispatcher?.close()
    }

    /** The key this store was activated under; null before. Guarded by [owners]. */
    private var ownerKey: OwnerKey? = null

    override fun onInsert(
        id: ByteArray,
        walletId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        hasClosedAt: Boolean,
        closedAt: Long,
        gateKeys: Array<ByteArray>,
        body: ByteArray,
        outHolder: ByteArray,
    ): Int {
        require(outHolder.size == OUT_HOLDER_LENGTH) { "outHolder must be $OUT_HOLDER_LENGTH bytes" }
        return admitted { insertRow(id, walletId, intentKey, isOpen, createdAt, hasClosedAt, closedAt, gateKeys, body, outHolder) }
    }

    private fun insertRow(
        id: ByteArray,
        walletId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        hasClosedAt: Boolean,
        closedAt: Long,
        gateKeys: Array<ByteArray>,
        body: ByteArray,
        outHolder: ByteArray,
    ): Int {
        val answer = write {
            val dao = database.pendingOperationDao()
            dao.openHolderOfIntent(networkRaw, walletId, intentKey)?.let { holder ->
                holder.copyInto(outHolder, endIndex = OPERATION_ID_LENGTH)
                return@write INTENT_HELD
            }
            gateKeys.forEachIndexed { index, key ->
                dao.openHolderOfGate(networkRaw, walletId, key)?.let { holder ->
                    holder.copyInto(outHolder, endIndex = OPERATION_ID_LENGTH)
                    outHolder[16] = (index ushr 24).toByte()
                    outHolder[17] = (index ushr 16).toByte()
                    outHolder[18] = (index ushr 8).toByte()
                    outHolder[19] = index.toByte()
                    return@write GATE_HELD
                }
            }
            dao.insert(
                PendingOperationEntity(
                    operationId = id,
                    networkRaw = networkRaw,
                    walletId = walletId,
                    intentKey = intentKey,
                    isOpen = isOpen,
                    createdAt = createdAt,
                    closedAt = closedAt.takeIf { hasClosedAt },
                    body = body,
                ),
            )
            dao.insertGates(gateKeys.map { PendingOperationGateEntity(operationId = id, key = it) })
            OK
        }
        if (answer == OK) syncWriteAheadLog()
        return answer
    }

    override fun onPut(
        id: ByteArray,
        walletId: ByteArray,
        intentKey: String,
        isOpen: Boolean,
        createdAt: Long,
        hasClosedAt: Boolean,
        closedAt: Long,
        gateKeys: Array<ByteArray>,
        body: ByteArray,
    ): Int = admitted {
        val answer = write {
            val dao = database.pendingOperationDao()
            val changed = dao.update(
                networkRaw = networkRaw,
                operationId = id,
                intentKey = intentKey,
                isOpen = isOpen,
                createdAt = createdAt,
                closedAt = closedAt.takeIf { hasClosedAt },
                body = body,
            )
            if (changed == 0) return@write NOT_FOUND
            val stored = dao.gateKeys(id)
            val same = stored.size == gateKeys.size &&
                stored.indices.all { stored[it].contentEquals(gateKeys[it]) }
            if (!same) {
                dao.deleteGates(id)
                dao.insertGates(gateKeys.map { PendingOperationGateEntity(operationId = id, key = it) })
            }
            OK
        }
        if (answer == OK) syncWriteAheadLog()
        answer
    }

    override fun onDelete(id: ByteArray): Int = admitted {
        val answer = write {
            if (database.pendingOperationDao().delete(networkRaw, id) == 0) NOT_FOUND else OK
        }
        if (answer == OK) syncWriteAheadLog()
        answer
    }

    override fun onGet(id: ByteArray): ByteArray? =
        admitted { write { database.pendingOperationDao().body(networkRaw, id) } }

    // `walletId == null` lists this network's rows only: what Rust does
    // first with the full list is to delete every row never dispatched.
    override fun onList(walletId: ByteArray?, openOnly: Boolean): Array<ByteArray> =
        admitted { write { database.pendingOperationDao().bodies(networkRaw, walletId, openOnly) } }.toTypedArray()

    override fun onPurgeWallet(walletId: ByteArray): Long = admitted {
        val removed = write {
            database.pendingOperationDao().deleteByWalletOnNetwork(networkRaw, walletId)
        }
        if (removed > 0) syncWriteAheadLog()
        removed.toLong()
    }

    /**
     * Run one callback of an active store. [retire] waits for it to end, so
     * nothing it does (the transaction, the log sync) runs after the store
     * was retired.
     */
    private inline fun <T> admitted(call: () -> T): T = admission.read {
        check(state == State.ACTIVE) { "the pending operation store is not in use" }
        call()
    }

    /** Run [block] in one transaction on the store's thread. Call inside [admitted]. */
    private fun <T> write(block: suspend () -> T): T {
        return runBlocking(dispatcher) {
            database.withTransaction {
                // Checked again on the store's thread: a call that was
                // waiting for it when the store was retired writes nothing.
                check(state == State.ACTIVE) { "the pending operation store is not in use" }
                block()
            }
        }
    }

    /**
     * Ask the system to write the write-ahead log to the device. Only the
     * `-wal` file is opened: closing a descriptor on the main database file
     * would drop SQLite's locks on it. Opened for each call, because a
     * descriptor kept open can point at a log SQLite has since replaced.
     */
    private fun syncWriteAheadLog() {
        try {
            val file = runBlocking(dispatcher) { walFileOnStoreThread() } ?: return
            FileInputStream(file).use { it.fd.sync() }
            walSyncs.incrementAndGet()
        } catch (failure: Exception) {
            failedWalSyncs.incrementAndGet()
            Log.w(TAG, "could not sync the write-ahead log after a save: ${failure.javaClass.name}")
        }
    }

    private fun walFileOnStoreThread(): File? {
        if (!walFileResolved) {
            val helper = database.openHelper
            val writable = helper.writableDatabase
            // An in-memory database has no file (its path is ":memory:", not
            // null), and without write-ahead logging every commit is synced
            // by SQLite itself.
            walFile = if (helper.databaseName == null || !writable.isWriteAheadLoggingEnabled) {
                null
            } else {
                writable.path?.let { File("$it-wal") }
            }
            walFileResolved = true
        }
        return walFile
    }

    /** A database file, or one in-memory database, and a network (`Network.ffiValue`). */
    private data class OwnerKey(val database: Any, val networkRaw: Int)

    internal companion object {
        private const val TAG = "PendingOperationStore"

        /**
         * The store Rust currently uses for each database and network, in
         * this process. Guards itself, and each store's state change.
         */
        private val owners = HashMap<OwnerKey, PendingOperationRowStore>()

        /**
         * What two [DashDatabase] objects opened on one file have in common:
         * the file's path. An in-memory database is only itself.
         */
        private fun databaseIdentity(database: DashDatabase): Any {
            val helper = database.openHelper
            if (helper.databaseName == null) return database
            val path = helper.writableDatabase.path ?: return database
            return runCatching { File(path).canonicalPath }.getOrDefault(path)
        }

        /** The store that answers for [database] and [network] now, if any. */
        internal fun ownerOf(database: DashDatabase, network: Network): PendingOperationRowStore? =
            synchronized(owners) { owners[OwnerKey(databaseIdentity(database), network.ffiValue)] }
    }
}
