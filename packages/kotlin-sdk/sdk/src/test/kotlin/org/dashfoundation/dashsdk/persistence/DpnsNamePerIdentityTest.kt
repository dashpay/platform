package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * A name traded between two identities on the device: each keeps its own row, so the seller reads
 * "Sold" while the buyer owns it.
 */
@RunWith(RobolectricTestRunner::class)
class DpnsNamePerIdentityTest {

    private val context: Context = ApplicationProvider.getApplicationContext()
    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val wallet = ByteArray(32) { 1 }
    private val otherWallet = ByteArray(32) { 2 }
    private val alice = ByteArray(32) { 3 }
    private val bob = ByteArray(32) { 4 }
    private val document = ByteArray(32) { 5 }

    @Before
    fun setUp() {
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
        use(DashDatabase.create(context))
    }

    @After
    fun tearDown() {
        db.close()
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
    }

    private fun use(database: DashDatabase) {
        db = database
        handler = PlatformWalletPersistenceHandler(database, Dispatchers.Unconfined)
    }

    private fun round(walletId: ByteArray, block: () -> Unit) {
        handler.onChangesetBegin(walletId)
        block()
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))
    }

    private fun identity(walletId: ByteArray, identityId: ByteArray, vararg names: String) =
        round(walletId) {
            handler.onPersistIdentityUpsert(
                walletId, identityId, 1, 0, false, 0, 0, true, walletId,
                names.toList().toTypedArray(), LongArray(names.size), false, null, null, null,
                ByteArray(32), false, ByteArray(8), false, null,
            )
        }

    private fun row(
        walletId: ByteArray,
        identityId: ByteArray,
        soldTo: ByteArray? = null,
        documentId: ByteArray = document,
        at: Long = 10,
    ) = handler.onPersistDpnsNameState(
        walletId, documentId, identityId, soldTo != null, soldTo ?: ByteArray(32), "Alice", "a11ce",
        "dash", false, 0, if (soldTo != null) 1 else 0, 1, 2, 3, at,
    )

    private suspend fun owned(identityId: ByteArray) =
        db.dpnsNameDao().observeByIdentity(identityId, TESTNET).first().map { it.label }

    private suspend fun card(identityId: ByteArray): DpnsNameEntity =
        db.dpnsNameDao().observeMarketplaceByIdentity(identityId, TESTNET).first().single()

    private suspend fun assertSold(from: ByteArray, to: ByteArray) {
        assertTrue(owned(from).isEmpty())
        val sold = card(from)
        assertEquals(1, sold.saleStatusRaw)
        assertArrayEquals(to, sold.counterpartyIdentityId)
        assertEquals(listOf("Alice"), owned(to))
        assertEquals(0, card(to).saleStatusRaw)
        assertArrayEquals("the document's row is the owner's", to, db.dpnsNameDao().getByDocumentId(document)!!.identityId)
    }

    private suspend fun assertSoldAlsoAfterARestart(from: ByteArray, to: ByteArray) {
        assertSold(from, to)
        db.close()
        use(DashDatabase.create(context))
        assertSold(from, to)
    }

    @Test
    fun shouldShowASaleOnBothIdentitiesOfOneWallet() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        identity(wallet, alice, "Alice")
        identity(wallet, bob)
        round(wallet) { row(wallet, alice) }

        identity(wallet, alice)
        identity(wallet, bob, "Alice")
        round(wallet) {
            row(wallet, alice, soldTo = bob)
            row(wallet, bob)
        }
        assertSoldAlsoAfterARestart(from = alice, to = bob)

        // Sold back, then sold again: one row each, with the latest state.
        identity(wallet, bob)
        identity(wallet, alice, "Alice")
        round(wallet) {
            row(wallet, alice, at = 20)
            row(wallet, bob, soldTo = alice, at = 20)
        }
        assertSold(from = bob, to = alice)
        identity(wallet, alice)
        identity(wallet, bob, "Alice")
        round(wallet) {
            row(wallet, alice, soldTo = bob, at = 30)
            row(wallet, bob, at = 30)
        }
        assertSold(from = alice, to = bob)
        assertEquals(30L, card(alice).marketplaceUpdatedAt)
        assertEquals(2L, db.dpnsNameDao().count().first())
    }

    @Test
    fun shouldShowASaleBetweenTwoWalletsWhicheverSyncsLast() = runTest {
        for (id in listOf(wallet, otherWallet)) handler.onPersistWalletMetadata(id, TESTNET, id, 0)
        identity(wallet, alice, "Alice")
        identity(otherWallet, bob, "Alice")
        round(otherWallet) { row(otherWallet, bob) }
        identity(wallet, alice)
        round(wallet) { row(wallet, alice, soldTo = bob) }
        assertSoldAlsoAfterARestart(from = alice, to = bob)

        round(otherWallet) { row(otherWallet, bob, at = 20) }
        assertSold(from = alice, to = bob)
    }

    @Test
    fun shouldReportAMainNameOnlyWhileTheIdentityOwnsIt() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        identity(wallet, alice)
        identity(wallet, bob)
        for (id in listOf(alice, bob)) db.identityDao().updateMainDpnsName(id, "Alice", 0)
        suspend fun mainName(id: ByteArray) =
            db.dpnsNameDao().ownedMainName(db.identityDao().getByIdentityId(id)!!)
        assertEquals("trusted before any name is stored", "Alice", mainName(alice))

        identity(wallet, bob, "Alice")
        assertNull("another identity owns it", mainName(alice))

        round(wallet) {
            row(wallet, alice, soldTo = bob)
            row(wallet, bob)
        }
        db.dpnsNameDao().upsert(
            DpnsNameEntity(networkRaw = MAINNET, label = "Alice", normalizedLabel = "a11ce", identityId = alice),
        )
        assertNull("sold here, whatever it owns on another network", mainName(alice))
        assertEquals("Alice", mainName(bob))
    }

    /** What a screen shows for an identity whose user picked no main name. */
    @Test
    fun shouldKeepADisplayNameTheIdentityOwns() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        suspend fun shown() = db.identityDao().getByIdentityId(alice)!!.dpnsName
        identity(wallet, alice)
        assertNull(shown())

        identity(wallet, alice, "Alice", "Carol")
        assertEquals("Alice", shown())

        identity(wallet, alice, "Carol", "Alice")
        assertEquals("kept while it is owned", "Alice", shown())

        identity(wallet, alice, "Carol")
        assertEquals("the first name left", "Carol", shown())

        identity(wallet, alice)
        assertNull(shown())
        assertNull("the user's pick is not touched", db.identityDao().getByIdentityId(alice)!!.mainDpnsName)
    }

    /** Rust finds a sale by comparing these labels with Platform's list. */
    @Test
    fun shouldRestoreANameOnlyForTheIdentityThatOwnsIt() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        handler.onPersistAccountRegistration(
            wallet, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 1 },
        )
        identity(wallet, alice, "Zoe")
        identity(wallet, bob, "Alice", "Bob")
        round(wallet) {
            row(wallet, alice, soldTo = bob)
            row(wallet, bob)
        }
        db.dpnsNameDao().upsert(
            DpnsNameEntity(networkRaw = MAINNET, label = "Main", normalizedLabel = "ma1n", identityId = bob),
        )

        val restored = handler.onLoadWalletList().single().identities
            .associate { it.identityId.first() to it.dpnsNames.toList() }
        assertEquals(mapOf(alice.first() to listOf("Zoe"), bob.first() to listOf("Alice", "Bob")), restored)
    }

    /** The name was deleted and registered again: the identity still has one row for it. */
    @Test
    fun shouldReplaceAnIdentitysRowWhenTheNameIsRegisteredAgain() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        identity(wallet, alice, "Alice")
        round(wallet) { row(wallet, alice, soldTo = bob) }
        val again = ByteArray(32) { 6 }
        round(wallet) {
            row(wallet, alice, documentId = again)
            handler.onRemoveDpnsNameState(wallet, document, alice)
        }
        assertArrayEquals(again, card(alice).documentId)
        assertEquals(0, card(alice).saleStatusRaw)
    }

    @Test
    fun shouldRemoveOneSideWithoutTheOther() = runTest {
        handler.onPersistWalletMetadata(wallet, TESTNET, wallet, 0)
        identity(wallet, alice)
        identity(wallet, bob, "Alice")
        round(wallet) {
            row(wallet, alice, soldTo = bob)
            row(wallet, bob)
        }

        round(wallet) { handler.onRemoveDpnsNameState(wallet, document, bob) }
        assertNull(card(bob).documentId)
        assertArrayEquals(document, card(alice).documentId)

        round(wallet) { handler.onPersistIdentityRemoval(wallet, bob) }
        assertTrue(db.dpnsNameDao().getAllByIdentity(bob).isEmpty())
        assertEquals(1, card(alice).saleStatusRaw)
    }

    @Test
    fun shouldKeepEveryNameOfAVersion26Store() = runTest {
        db.close()
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
        createVersion26Store()
        use(DashDatabase.create(context))

        assertEquals(3L, db.dpnsNameDao().count().first())
        val sold = db.dpnsNameDao().getAllByIdentity(alice).single()
        assertEquals(
            DpnsNameEntity(
                networkRaw = TESTNET, label = "Alice", normalizedLabel = "a11ce", acquiredAt = 7,
                identityId = sold.identityId, documentId = sold.documentId, isOwned = false,
                priceCredits = 8, saleStatusRaw = 1,
                counterpartyIdentityId = sold.counterpartyIdentityId, documentCreatedAtMs = 9,
                documentUpdatedAtMs = 10, documentTransferredAtMs = 11, marketplaceUpdatedAt = 12,
                createdAt = java.util.Date(13), lastUpdated = java.util.Date(14),
            ),
            sold,
        )
        assertArrayEquals(document, sold.documentId)
        assertArrayEquals(bob, sold.counterpartyIdentityId)
        assertEquals(listOf("Bob"), owned(bob))
        assertEquals(2, db.dpnsNameDao().getAllByIdentity(bob).size)

        // The buyer's row now fits next to the seller's.
        identity(wallet, bob, "Alice", "Bob")
        round(wallet) { row(wallet, bob) }
        assertEquals(1, card(alice).saleStatusRaw)
        assertEquals(listOf("Alice", "Bob"), owned(bob).sorted())

        db.identityDao().deleteByIdentityId(alice)
        assertTrue("names still go with their identity", db.dpnsNameDao().getAllByIdentity(alice).isEmpty())
    }

    /** Built from the exported version-26 schema, as a released app left it. */
    private fun createVersion26Store() {
        val schema = JSONObject(
            File("schemas/org.dashfoundation.dashsdk.persistence.DashDatabase/26.json").readText(),
        ).getJSONObject("database")
        val file = context.getDatabasePath(DashDatabase.DATABASE_NAME)
        file.parentFile!!.mkdirs()
        SQLiteDatabase.openOrCreateDatabase(file, null).use { old ->
            val entities = schema.getJSONArray("entities")
            for (i in 0 until entities.length()) {
                val entity = entities.getJSONObject(i)
                val table = entity.getString("tableName")
                fun create(sql: String) = old.execSQL(sql.replace("\${TABLE_NAME}", table))
                create(entity.getString("createSql"))
                val indices = entity.optJSONArray("indices") ?: continue
                for (j in 0 until indices.length()) create(indices.getJSONObject(j).getString("createSql"))
            }
            val setup = schema.getJSONArray("setupQueries")
            for (i in 0 until setup.length()) old.execSQL(setup.getString(i))
            old.version = 26

            old.execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (?, ?, ?, 0, 0, 0, 0, 0, 0)",
                arrayOf<Any>(wallet, wallet, TESTNET),
            )
            for (id in listOf(alice, bob)) insertIdentity(old, id)
            fun name(network: Int, label: String, normalized: String, id: ByteArray, sold: Boolean) =
                old.execSQL(
                    "INSERT INTO dpns_names (networkRaw, label, normalizedLabel, parentDomainName, " +
                        "normalizedParentDomainName, acquiredAt, identityId, documentId, isOwned, " +
                        "priceCredits, saleStatusRaw, counterpartyIdentityId, documentCreatedAtMs, " +
                        "documentUpdatedAtMs, documentTransferredAtMs, marketplaceUpdatedAt, " +
                        "createdAt, lastUpdated) " +
                        "VALUES (?, ?, ?, 'dash', 'dash', 7, ?, ?, ?, 8, ?, ?, 9, 10, 11, 12, 13, 14)",
                    arrayOf<Any?>(
                        network, label, normalized, id, document, if (sold) 0 else 1,
                        if (sold) 1 else 0, if (sold) bob else null,
                    ),
                )
            name(TESTNET, "Alice", "a11ce", alice, sold = true)
            name(TESTNET, "Bob", "b0b", bob, sold = false)
            name(MAINNET, "Alice", "a11ce", bob, sold = false)
        }
    }

    /** Zero or empty for every required column but the id, whatever the version-26 table has. */
    private fun insertIdentity(old: SQLiteDatabase, id: ByteArray) {
        val columns = mutableListOf<String>()
        val values = mutableListOf<String>()
        old.rawQuery("PRAGMA table_info(identities)", null).use { c ->
            while (c.moveToNext()) {
                val name = c.getString(1)
                if (name != "identityId" && c.getInt(3) == 0) continue
                columns += "`$name`"
                values += when {
                    name == "identityId" -> "x'" + id.joinToString("") { "%02x".format(it) } + "'"
                    c.getString(2) == "INTEGER" -> "0"
                    c.getString(2) == "BLOB" -> "x''"
                    else -> "''"
                }
            }
        }
        old.execSQL("INSERT INTO identities (${columns.joinToString()}) VALUES (${values.joinToString()})")
    }

    private companion object {
        const val MAINNET = 0
        const val TESTNET = 1
    }
}
