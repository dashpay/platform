package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * One phrase imported on two test networks: testnet, devnet and regtest share address strings,
 * so both wallets hold the same Core addresses, and each keeps its own rows.
 */
@RunWith(RobolectricTestRunner::class)
class CoreAddressPerWalletTest {

    private val context: Context = ApplicationProvider.getApplicationContext()
    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val devnetWallet = ByteArray(32) { 1 }
    private val testnetWallet = ByteArray(32) { 2 }
    private val group = ByteArray(32) { 9 }
    private val noIdentity = ByteArray(32)
    private val txid = ByteArray(32) { 3 }

    @Before
    fun setUp() {
        context.deleteDatabase(DashDatabase.DATABASE_NAME)
        use(DashDatabase.createInMemory(context))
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

    /** What Rust sends when a wallet is created: the wallet, its account and the address pool. */
    private fun import(walletId: ByteArray, network: Int) {
        assertEquals(0, handler.onPersistWalletMetadata(walletId, network, group, 0))
        assertEquals(
            0,
            handler.onPersistAccountRegistration(
                walletId, 0, 0, 0, 0, 0, noIdentity, noIdentity, ByteArray(78) { network.toByte() },
            ),
        )
        for (index in 0..2) {
            assertEquals(
                0,
                handler.onPersistAccountAddressPoolEntry(
                    walletId, 0, 0, 0, 0, 0, noIdentity, noIdentity,
                    0, ByteArray(33), true, 0, index, false, "y$index", "m/44'/1'/0'/0/$index",
                ),
            )
        }
    }

    private fun receive(walletId: ByteArray, address: String, fundingTxid: ByteArray = txid) = assertEquals(
        0,
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 1_000, address, ByteArray(25), 7, false, true, false, false,
        ),
    )

    private suspend fun rowsOf(walletId: ByteArray): List<CoreAddressEntity> =
        db.accountDao().observeByWallet(walletId).first()
            .flatMap { db.coreAddressDao().observeByAccount(it.id).first() }

    private suspend fun addressesOf(walletId: ByteArray) = rowsOf(walletId).map { it.address }

    /** The coins the next start hands back to Rust. */
    private fun restoredCoins(walletId: ByteArray) =
        handler.onLoadWalletList().single { it.walletId.contentEquals(walletId) }.utxos.size

    @Test
    fun shouldKeepTheFirstWalletsAddressesWhenThePhraseIsImportedOnASecondNetwork() = runTest {
        import(devnetWallet, DEVNET)
        receive(devnetWallet, "y0")
        import(testnetWallet, TESTNET)

        assertEquals(listOf("y0", "y1", "y2"), addressesOf(devnetWallet))
        assertEquals(listOf("y0", "y1", "y2"), addressesOf(testnetWallet))

        handler.deleteWalletData(testnetWallet)
        assertEquals(listOf("y0", "y1", "y2"), addressesOf(devnetWallet))
        assertEquals("the coin on a shared address stays too", 1, restoredCoins(devnetWallet))
    }

    /** The account screen's queries find an output by its address, which both wallets hold. */
    @Test
    fun shouldGiveEachAccountOnlyItsOwnWalletsOutputsAndTransactions() = runTest {
        import(devnetWallet, DEVNET)
        import(testnetWallet, TESTNET)
        val onDevnet = ByteArray(32) { 11 }
        val onTestnet = listOf(ByteArray(32) { 12 }, ByteArray(32) { 13 })
        receive(devnetWallet, "y0", onDevnet)
        onTestnet.forEach { receive(testnetWallet, "y0", it) }

        assertAccountHolds(devnetWallet, listOf(onDevnet))
        assertAccountHolds(testnetWallet, onTestnet)

        handler.deleteWalletData(testnetWallet)
        assertAccountHolds(devnetWallet, listOf(onDevnet))
    }

    private suspend fun assertAccountHolds(walletId: ByteArray, txids: List<ByteArray>) {
        val accountId = db.accountDao().observeByWallet(walletId).first().single().id
        assertEquals(
            txids.map { it.toHex() },
            db.txoDao().observeByAccount(walletId, accountId).first().map { it.txid!!.toHex() }.sorted(),
        )
        assertEquals(
            txids.size,
            db.transactionDao().countAccountTransactions(walletId, accountId).first(),
        )
    }

    /** The row's used flag speaks for one network. */
    @Test
    fun shouldLookAnAddressUpInOneWallet() = runTest {
        import(devnetWallet, DEVNET)
        assertNull(db.coreAddressDao().getByAddress(testnetWallet, "y0"))
        receive(testnetWallet, "y0")
        val coin = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertNull("no link to the other wallet's row", coin.coreAddressId)
    }

    /**
     * An output two wallets deliver, as when both hold one address, has one row: it follows the
     * wallet that wrote last, and its link must follow with it or the round fails.
     */
    @Test
    fun shouldMoveAnOutputsLinkWithItsWallet() = runTest {
        import(devnetWallet, DEVNET)
        import(testnetWallet, TESTNET)
        receive(devnetWallet, "y0")
        assertEquals(0, handler.onPersistWalletMetadata(otherWallet, DEVNET, ByteArray(32) { 8 }, 0))

        receive(testnetWallet, "y0")
        val moved = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertArrayEquals(testnetWallet, moved.walletId)
        assertEquals("y0", moved.coreAddressId)

        receive(otherWallet, "y0")
        val unlinked = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertArrayEquals(otherWallet, unlinked.walletId)
        assertNull("this wallet has no row for the address", unlinked.coreAddressId)
    }

    /**
     * A version-25 store damaged as the old key left it: the testnet import holds every row,
     * the devnet wallet none, and the devnet wallet's coin still names the row.
     */
    @Test
    fun shouldKeepEveryRowAndRepairTheWalletThatLostItsOwn() = runTest {
        db.close()
        createVersion25Store()
        use(DashDatabase.create(context))

        assertEquals(listOf("y0", "y1", "y2"), addressesOf(testnetWallet))
        assertEquals("the stored flags stay", listOf(false, true, false), rowsOf(testnetWallet).map { it.isUsed })

        val repaired = rowsOf(devnetWallet)
        assertEquals(listOf("y0", "y1", "y2"), repaired.map { it.address })
        assertEquals("used where this wallet was paid", listOf(true, false, false), repaired.map { it.isUsed })
        assertEquals("m/44'/1'/0'/0/1", repaired[1].derivationPath)

        assertEquals("a wallet of another phrase gets no copy", emptyList<String>(), addressesOf(otherWallet))
        assertEquals("nor does a mainnet one", emptyList<String>(), addressesOf(mainnetWallet))
        assertNotNull("a row without an account is kept", db.coreAddressDao().getByAddress(ByteArray(0), "yNoAccount"))
        assertEquals(4 + 3, db.coreAddressDao().count().first().toInt())

        val coin = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertEquals("y0", coin.coreAddressId)
        assertEquals(1_000L, coin.amount)
        assertEquals(1, restoredCoins(devnetWallet))
        val foreign = db.txoDao().getByOutpoint(makeOutpoint(txid, 1))!!
        assertNull("a link to a row of no account is dropped, the output is not", foreign.coreAddressId)

        handler.deleteWalletData(testnetWallet)
        assertEquals(3, addressesOf(devnetWallet).size)
        assertEquals(1, restoredCoins(devnetWallet))
    }

    private val otherWallet = ByteArray(32) { 5 }
    private val mainnetWallet = ByteArray(32) { 6 }

    /** Built from the exported version-25 schema, as a released app left it. */
    private fun createVersion25Store() {
        val schema = JSONObject(
            File("schemas/org.dashfoundation.dashsdk.persistence.DashDatabase/25.json").readText(),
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
            old.version = 25

            val wallets = listOf(
                Triple(devnetWallet, DEVNET, group),
                Triple(testnetWallet, TESTNET, group),
                Triple(otherWallet, DEVNET, ByteArray(32) { 8 }),
                Triple(mainnetWallet, MAINNET, group),
            )
            for ((index, wallet) in wallets.withIndex()) {
                old.execSQL(
                    "INSERT INTO wallets (walletId, walletGroupId, networkRaw, birthHeight, " +
                        "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                        "VALUES (?, ?, ?, 0, 0, 0, 0, 0, 0)",
                    arrayOf<Any>(wallet.first, wallet.third, wallet.second),
                )
                old.execSQL(
                    "INSERT INTO accounts (id, walletId, accountType, accountIndex, accountTypeName, " +
                        "balanceConfirmed, balanceUnconfirmed, externalHighestUsed, " +
                        "internalHighestUsed, standardTag, registrationIndex, keyClass, " +
                        "userIdentityId, friendIdentityId, accountExtendedPubKeyBytes, createdAt, " +
                        "lastUpdated) VALUES (?, ?, 0, 0, 'BIP44', 0, 0, 0, 0, 0, 0, 0, x'', x'', ?, 0, 0)",
                    arrayOf<Any>(index + 1, wallet.first, ByteArray(78) { index.toByte() }),
                )
            }
            fun address(address: String, index: Int, used: Int, accountId: Int?) = old.execSQL(
                "INSERT INTO core_addresses (address, publicKey, poolTypeTag, addressIndex, " +
                    "derivationPath, isUsed, firstSeenHeight, lastSeenHeight, balance, createdAt, " +
                    "lastUpdated, accountId) VALUES (?, x'', 0, ?, ?, ?, 0, 0, 0, 0, 0, ?)",
                arrayOf(address, index, "m/44'/1'/0'/0/$index", used, accountId),
            )
            for (index in 0..2) address("y$index", index, used = if (index == 1) 1 else 0, accountId = 2)
            address("yNoAccount", 9, used = 0, accountId = null)
            old.execSQL(
                "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                    "blockTimestamp, blockPosition, hasBlockPosition, direction, transactionType, " +
                    "transactionTypeKind, netAmount, label, firstSeen, createdAt, lastUpdated) " +
                    "VALUES (?, x'0102', 2, 7, 0, 0, 0, 0, 'Standard', 0, 100, '', 5, 0, 0)",
                arrayOf(txid),
            )
            for ((vout, address) in listOf("y0", "yNoAccount").withIndex()) {
                old.execSQL(
                    "INSERT INTO txos (outpoint, vout, amount, address, scriptPubKey, height, " +
                        "isCoinbase, isConfirmed, isInstantLocked, isLocked, isSpent, createdAt, " +
                        "lastUpdated, walletId, txid, coreAddressId) " +
                        "VALUES (?, ?, 1000, ?, x'', 7, 0, 1, 0, 0, 0, 0, 0, ?, ?, ?)",
                    arrayOf<Any>(makeOutpoint(txid, vout), vout, address, devnetWallet, txid, address),
                )
            }
        }
    }

    private companion object {
        const val MAINNET = 0
        const val TESTNET = 1
        const val DEVNET = 2
    }
}
