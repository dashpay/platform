package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteException
import androidx.room.Room
import androidx.sqlite.db.SupportSQLiteDatabase
import androidx.sqlite.db.SupportSQLiteOpenHelper
import androidx.sqlite.db.SupportSQLiteStatement
import androidx.sqlite.db.framework.FrameworkSQLiteOpenHelperFactory
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.PendingOperationStoreCheckNative
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.AssumptionViolatedException
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Rust's own check of a host store, run against the store the SDK ships
 * ([PendingOperationRowStore]) through the real JNI trampolines, on an
 * on-disk database with the store's own thread: the cases every store must
 * pass, and what Rust is told when the store fails.
 *
 * Needs a native library built with `./build_android.sh --test-hooks`;
 * skipped without it, unless the run passes `-PrequireTestHooks=true` (as
 * CI does), which makes the missing hook a failure.
 */
@RunWith(AndroidJUnit4::class)
class PendingOperationStoreConformanceTest {

    private val context: Context = InstrumentationRegistry.getInstrumentation().targetContext
    private val name = "pending-operation-conformance.db"
    private var db: DashDatabase? = null

    @Before
    fun setUp() {
        context.deleteDatabase(name)
    }

    @After
    fun tearDown() {
        runCatching { db?.close() }
        context.deleteDatabase(name)
    }

    private fun open(factory: SupportSQLiteOpenHelper.Factory? = null): DashDatabase {
        val builder = Room.databaseBuilder(context, DashDatabase::class.java, name)
        if (factory != null) builder.openHelperFactory(factory)
        return builder.build().also { db = it }
    }

    /** Run Rust's check, skipping (or failing, when the run requires hooks) a library without it. */
    private fun check(store: PendingOperationRowStore) {
        try {
            PendingOperationStoreCheckNative.check(store)
        } catch (e: UnsatisfiedLinkError) {
            val required = InstrumentationRegistry.getArguments()
                .getString("requireTestHooks")
                ?.toBoolean() == true
            if (required) {
                throw AssertionError(
                    "requireTestHooks is set but the library has no test hook; " +
                        "build with ./build_android.sh --test-hooks",
                    e,
                )
            }
            throw AssumptionViolatedException(
                "library built without the test-hooks feature; run ./build_android.sh --test-hooks",
                e,
            )
        }
    }

    /**
     * The failure Rust's check ends with. Not `assertThrows`: that would turn
     * the skip of a library without the test hook into a failed test.
     */
    private fun failureOfCheck(store: PendingOperationRowStore): DashSDKException {
        try {
            check(store)
        } catch (e: DashSDKException) {
            return e
        }
        throw AssertionError("Rust's check passed on a store that cannot answer")
    }

    @Test
    fun shouldPassRustsCheckOfAHostStoreOnAnOnDiskDatabase() {
        val store = PendingOperationRowStore(open(), Network.TESTNET)
        store.activate()
        try {
            check(store)

            // Every save asked for a sync of the write-ahead log, and none failed.
            assertTrue("no write-ahead log sync was made", store.walSyncCount > 0)
            assertEquals(0L, store.failedWalSyncCount)
        } finally {
            store.retire()
        }
    }

    @Test
    fun shouldTellRustTheClassOfTheFailureOfARetiredStore() {
        val store = PendingOperationRowStore(open(), Network.TESTNET)
        store.activate()
        store.retire()

        val failure = failureOfCheck(store)

        assertEquals(ERROR_PENDING_OPERATION_STORE, failure.code)
        assertTrue(failure.message.orEmpty(), failure.message.orEmpty().contains("java.lang.IllegalStateException"))
    }

    @Test
    fun shouldTellRustTheClassOfAFailedWriteAndNotItsMessage() {
        val faults = FailingInserts()
        val store = PendingOperationRowStore(open(faults), Network.TESTNET)
        store.activate()
        try {
            val failure = failureOfCheck(store)

            assertEquals(ERROR_PENDING_OPERATION_STORE, failure.code)
            val message = failure.message.orEmpty()
            assertTrue(message, message.contains(SQLiteException::class.java.name))
            // The message of a storage failure can carry SQL and paths.
            assertFalse(message, message.contains(FailingInserts.MESSAGE))
            assertFalse(message, message.contains("pending_operations"))
        } finally {
            store.retire()
        }
    }

    private companion object {
        /**
         * `PlatformWalletFFIResultCode::ErrorPendingOperationStore` (103), as the raw JNI
         * exception carries it: shifted by `support::PWFFI_CODE_OFFSET` (1000).
         */
        const val ERROR_PENDING_OPERATION_STORE = 1103
    }
}

/** Fails every insert of a pending operation row, as a full disk would. */
private class FailingInserts : SupportSQLiteOpenHelper.Factory {
    private val real = FrameworkSQLiteOpenHelperFactory()

    override fun create(configuration: SupportSQLiteOpenHelper.Configuration): SupportSQLiteOpenHelper =
        Helper(real.create(configuration))

    private inner class Helper(private val delegate: SupportSQLiteOpenHelper) : SupportSQLiteOpenHelper by delegate {
        override val writableDatabase: SupportSQLiteDatabase get() = Db(delegate.writableDatabase)
        override val readableDatabase: SupportSQLiteDatabase get() = Db(delegate.readableDatabase)
    }

    private inner class Db(private val delegate: SupportSQLiteDatabase) : SupportSQLiteDatabase by delegate {
        override fun compileStatement(sql: String): SupportSQLiteStatement =
            if (sql.startsWith("INSERT OR ABORT INTO `pending_operations`")) throw SQLiteException(MESSAGE)
            else delegate.compileStatement(sql)
    }

    companion object {
        const val MESSAGE = "injected write failure at /data/secret/path"
    }
}
