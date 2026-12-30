package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.ffi.ChainForkTestHook
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingInputEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountInvolvementEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionAccountingEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * How the Room store follows a chain fork, and what a transaction's row says to
 * each of the wallets that share it. The cases of
 * `ChainTruncationPersistTests.swift`.
 *
 * The fork keeps block 100. "Above" is a height it replaced.
 */
@RunWith(AndroidJUnit4::class)
abstract class ChainForkStoreTest {

    internal abstract val host: ForkHost

    private val fork = 100
    private val above = 101
    private val a = ByteArray(32) { 0x0A }
    private val b = ByteArray(32) { 0x0B }

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler
    private val accounts = HashMap<String, Long>()

    @Before
    fun setUp() = open()

    @After
    fun tearDown() = db.close()

    private fun open() {
        if (::db.isInitialized) db.close()
        accounts.clear()
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        restart()
    }

    /** A new process over the same store. */
    private fun restart() {
        // The txids here are no hashes of their transactions, which the native
        // decoder would refuse.
        handler = PlatformWalletPersistenceHandler(
            db, Dispatchers.Unconfined, null, null, { _, body -> inputsOf(body) }, null, null,
            { _, _ -> null }, false, host.rules,
        )
    }

    // ── Fixtures ──────────────────────────────────────────────────────

    private fun txid(byte: Int) = ByteArray(32) { byte.toByte() }

    private fun out(byte: Int, vout: Int = 0) = makeOutpoint(txid(byte), vout)

    /** A plain transaction with one output that spends [spends]. */
    private fun body(vararg spends: ByteArray): ByteArray {
        var bytes = byteArrayOf(2, 0, 0, 0, spends.size.toByte())
        for (spend in spends) bytes += spend + byteArrayOf(0, -1, -1, -1, -1)
        return bytes + byteArrayOf(1, 0xe8.toByte(), 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    }

    private fun seed(fill: suspend () -> Unit) = runBlocking { fill() }

    private suspend fun wallet(id: ByteArray, synced: Int) {
        assertEquals(0, handler.onPersistWalletMetadata(id, 1, id, 0))
        db.walletDao().upsert(db.walletDao().getByWalletId(id)!!.copy(syncedHeight = synced))
        accounts[id.toHex()] = db.accountDao().insert(
            // Only a wallet with an account key is restored, and no two accounts have the same one.
            AccountEntity(
                walletId = id, accountType = 0, accountIndex = 0, accountTypeName = "Standard",
                accountExtendedPubKeyBytes = ByteArray(78) { id[0] },
            ),
        )
        // A coin that arrives finds its account by this, and is not restored without.
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = id, address = "yCoin", poolTypeTag = 0, addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/0", accountId = accounts[id.toHex()],
            ),
        )
    }

    /** A transaction [of] wallets, mined at [height] unless it is 0. */
    private suspend fun tx(
        byte: Int, height: Int, vararg of: ByteArray,
        context: Int = if (height == 0) 0 else 2, spends: List<ByteArray> = emptyList(), stub: Boolean = false,
    ) {
        db.transactionDao().upsert(
            TransactionEntity(
                txid = txid(byte),
                transactionData = if (stub) ByteArray(0) else body(*spends.toTypedArray()),
                context = context, blockHeight = height,
                blockHash = if (height > 0) ByteArray(32) { 8 } else null,
                blockTimestamp = if (height > 0) 1_700_000_000 else 0,
                blockPosition = if (height > 0) 3 else 0, hasBlockPosition = height > 0,
            ),
        )
        for (id in of) {
            db.transactionDao().upsertInvolvement(TransactionAccountInvolvementEntity(txid(byte), accounts[id.toHex()]!!))
            account(byte, id)
        }
    }

    private suspend fun account(byte: Int, id: ByteArray) =
        db.transactionDao().upsertAccounting(listOf(TransactionAccountingEntity(id, txid(byte), 1, 0, null)))

    @Suppress("LongParameterList")
    private suspend fun coin(
        byte: Int, vout: Int, of: ByteArray, spentBy: Int? = null, isSpent: Boolean? = null,
        locked: Boolean = false, height: Int? = null, heldFor: ByteArray? = null,
    ) {
        val parent = db.transactionDao().getByTxid(txid(byte))!!
        // As the store writes it: only a mined spender sets the flag.
        val mined = spentBy?.let { db.transactionDao().getByTxid(txid(it))!!.context >= 2 } ?: false
        db.txoDao().upsert(
            TxoEntity(
                outpoint = out(byte, vout), vout = vout, amount = 1_000, address = "yCoin",
                height = height ?: parent.blockHeight, isConfirmed = parent.blockHeight > 0,
                isInstantLocked = locked, isSpent = isSpent ?: mined, walletId = of, txid = txid(byte),
                spendingTxid = spentBy?.let(::txid), spendingInputIndex = spentBy?.let { 0 },
                accountId = accounts[of.toHex()], supersededByTxid = heldFor,
            ),
        )
    }

    private suspend fun claim(outpoint: ByteArray, spentBy: Int, of: ByteArray) =
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = outpoint, inputIndex = 0, spendingTxid = txid(spentBy),
                spendingTransactionTxid = txid(spentBy), walletId = of,
            ),
        )

    private suspend fun tombstone(outpoint: ByteArray, winner: Int, of: ByteArray, minedAt: Int? = null) =
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = outpoint, inputIndex = 0, spendingTxid = txid(winner), walletId = of,
                isSweptTombstone = true, winnerMinedHeight = minedAt,
            ),
        )

    private suspend fun assetLock(byte: Int, status: Int, of: ByteArray) = db.assetLockDao().upsert(
        AssetLockEntity(
            outPointHex = encodeOutPointHex(out(byte)), walletId = of, transactionBytes = body(),
            fundingTypeRaw = 0, identityIndexRaw = 0, amountDuffs = 1_000, statusRaw = status,
        ),
    )

    private suspend fun identity(id: Int, of: ByteArray) =
        db.identityDao().upsert(IdentityEntity(identityId = txid(id), networkRaw = 1, walletId = of))

    private suspend fun payment(byte: Int, owner: Int, direction: Int, status: Int) = db.dashpayDao().upsertPayments(
        listOf(DashpayPaymentEntity(1, txid(owner), txid(0xCC), 5, direction, status, txid(byte).toHex())),
    )

    /** `A` pays `B` at a height the fork replaced: one row with a coin and a record of each. */
    private suspend fun shared(locked: Boolean = false, syncedB: Int = above) {
        wallet(a, above)
        wallet(b, syncedB)
        tx(1, 90, a)
        tx(2, above, a, b, spends = listOf(out(1)))
        coin(1, 0, a, spentBy = 2)
        coin(2, 0, a, locked = locked)
        coin(2, 1, b, locked = locked)
        claim(out(0x60), 2, a)
        claim(out(0x60), 2, b)
    }

    // ── Rounds ────────────────────────────────────────────────────────

    private fun follow(
        id: ByteArray,
        height: Int = fork,
        removed: List<Int> = emptyList(),
        unconfirmed: List<Int> = emptyList(),
        restored: List<ByteArray> = emptyList(),
    ): Set<Int> {
        val answer = answer(id, height, removed, unconfirmed, restored)
        assertEquals("the round is stored", 0, answer.code)
        return answer.removed.mapTo(HashSet()) { it[0].toInt() }
    }

    private fun answer(
        id: ByteArray,
        height: Int = fork,
        removed: List<Int> = emptyList(),
        unconfirmed: List<Int> = emptyList(),
        restored: List<ByteArray> = emptyList(),
    ) = host.follow(handler, id, height, removed.map(::txid), unconfirmed.map(::txid), restored)

    /** One round of the wallet's account: a transaction, a coin it creates, and the locks after them. */
    @Suppress("LongParameterList")
    private fun store(
        id: ByteArray, byte: Int, context: Int, height: Int, spends: List<ByteArray> = emptyList(),
        coin: Boolean = true, vout: Int = 0, locks: List<Int> = emptyList(),
    ) {
        assertEquals(0, handler.onChangesetBegin(id))
        put(id, byte, context, height, spends, coin, vout)
        if (locks.isNotEmpty()) assertEquals(0, host.sendLocks(handler, id, locks.map(::txid)))
        assertEquals(0, handler.onChangesetEnd(id, true))
    }

    /** What [store] stores, inside the open round. */
    @Suppress("LongParameterList")
    private fun put(
        id: ByteArray, byte: Int, context: Int, height: Int, spends: List<ByteArray> = emptyList(),
        coin: Boolean = true, vout: Int = 0,
    ) {
        val none = ByteArray(32)
        assertEquals(0, handler.onWalletChangesetAccountBegin(id, 0, 0, 0, 0, 0, none, none, 0, false, 0, false))
        assertEquals(
            0,
            handler.onWalletChangesetTransaction(
                id, txid(byte), body(*spends.toTypedArray()), context, height,
                if (height > 0) ByteArray(32) { 9 } else none, 0, 0, "Standard", 0, 0, 0, false, "", 1,
                spends.packed(), spends.size, 0, 0, 0, 0, 0, none, none, 0, false,
            ),
        )
        if (coin) {
            // As Rust sets the lock: false once the transaction is mined.
            assertEquals(
                0,
                handler.onWalletChangesetUtxoAdded(
                    id, txid(byte), vout, 1_000, "yCoin", ByteArray(0), height, false, context >= 2, context == 1, false,
                ),
            )
        }
    }

    /** A sweep round. The winner is InstantSend-locked, unless it is [mined]. */
    private fun sweep(
        id: ByteArray, losers: List<Int>, winner: Int, released: List<ByteArray> = emptyList(), mined: Boolean = false,
        record: () -> Unit = {},
    ) {
        assertEquals(0, handler.onChangesetBegin(id))
        record()
        assertEquals(
            0,
            handler.onWalletChangesetTransactionsSwept(
                id, losers.map(::txid).packed(), losers.size, txid(winner), released.packed(), released.size,
                mined, if (mined) above else 0,
            ),
        )
        assertEquals(0, handler.onChangesetEnd(id, true))
    }

    // ── What is stored ────────────────────────────────────────────────

    private fun row(byte: Int): TransactionEntity? = runBlocking { db.transactionDao().getByTxid(txid(byte)) }

    private fun coin(byte: Int, vout: Int = 0): TxoEntity? = runBlocking { db.txoDao().getByOutpoint(out(byte, vout)) }

    private fun spender(byte: Int, vout: Int = 0): Int? = coin(byte, vout)?.spendingTxid?.get(0)?.toInt()

    /** The context and height Rust reads for one wallet. */
    private fun record(byte: Int, id: ByteArray): List<Int>? = handler.onGetCoreTxRecord(id, txid(byte))?.let {
        assertTrue("the body is every wallet's", it.txBytes.isNotEmpty())
        assertEquals(it.contextKind >= 2, it.blockHash.any { byte -> byte != 0.toByte() })
        listOf(it.contextKind.toInt(), it.blockHeight)
    }

    private fun restored(id: ByteArray) = handler.onLoadWalletList().single { it.walletId.contentEquals(id) }

    private fun claims(): List<List<Any?>> =
        rows("SELECT hex(outpoint), hex(walletId), isSweptTombstone FROM pending_inputs ORDER BY 1, 2")

    private fun rows(query: String): List<List<Any?>> = db.openHelper.writableDatabase.query(query).use { cursor ->
        List(cursor.count) {
            cursor.moveToNext()
            List(cursor.columnCount) { i -> cursor.getString(i) }
        }
    }

    private fun sql(statement: String) = db.openHelper.writableDatabase.execSQL(statement)

    /** Every row a fork can touch, without its timestamps. */
    private fun contents(where: String? = null): List<List<Any?>> = listOf(
        "SELECT 'tx', hex(txid), context, blockHeight, hex(blockHash), blockTimestamp, blockPosition, " +
            "hasBlockPosition, length(transactionData), NULL AS walletId FROM transactions",
        "SELECT 'coin', hex(outpoint), height, isConfirmed, isInstantLocked, isSpent, hex(spendingTxid), " +
            "spendingInputIndex, hex(supersededByTxid), hex(walletId) AS walletId FROM txos",
        "SELECT 'claim', hex(outpoint), hex(spendingTxid), hex(spendingTransactionTxid), isSweptTombstone, " +
            "winnerMinedHeight, hex(walletId) AS walletId FROM pending_inputs",
        "SELECT 'accounting', hex(txid), hex(walletId) AS walletId FROM transaction_accounting",
        "SELECT 'involved', hex(transactionTxid), hex(accounts.walletId) AS walletId " +
            "FROM transaction_account_involvements INNER JOIN accounts ON accounts.id = accountId",
        "SELECT 'payment', txid, hex(ownerIdentityId), statusRaw, NULL AS walletId FROM dashpay_payments",
        "SELECT 'wallet', syncedHeight, hex(walletId) AS walletId FROM wallets",
    ).flatMap { rows(if (where == null) it else "SELECT * FROM ($it) WHERE $where") }.sortedBy { it.toString() }

    // ── What goes and what stays ──────────────────────────────────────

    /** After a restart the wallet names nothing, so the store finds what is above the fork. */
    @Test
    fun shouldFollowAForkThatNamesNothing() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, a, spends = listOf(out(1, 0)))
            tx(3, above, a, spends = listOf(out(1, 1)))
            coin(1, 0, a, spentBy = 2)
            coin(1, 1, a, spentBy = 3)
            coin(1, 2, a)
            coin(2, 0, a)
            coin(3, 0, a, locked = true)
        }

        assertEquals(setOf(2), follow(a))

        assertNull(row(2))
        assertNull(coin(2))
        val kept = row(3)!!
        assertEquals(listOf(1, 0, 0, 0), listOf(kept.context, kept.blockHeight, kept.blockTimestamp, kept.blockPosition))
        assertNull(kept.blockHash)
        assertFalse(kept.hasBlockPosition)
        // What the wallet gets at the next launch.
        val wallet = restored(a)
        assertEquals(fork, wallet.syncedHeight)
        assertEquals(
            listOf("${out(1, 2).toHex()} 90 true false 2", "${out(3).toHex()} 0 false true 1"),
            wallet.utxos.map {
                val key = makeOutpoint(it.prevTxid, it.vout).toHex()
                "$key ${it.height} ${it.isConfirmed} ${it.isInstantLocked} ${it.parentContext}"
            }.sorted(),
        )
        val once = contents()
        assertEquals(emptySet<Int>(), follow(a))
        assertEquals("the same fork changes nothing more", once, contents())
    }

    @Test
    fun shouldKeepATransactionTheWalletKeptWithItsCoins() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, a, spends = listOf(out(1)))
            coin(1, 0, a, spentBy = 2)
            coin(2, 0, a)
        }

        assertEquals(emptySet<Int>(), follow(a, unconfirmed = listOf(2)))

        assertEquals(listOf(1, 0), row(2)!!.let { listOf(it.context, it.blockHeight) })
        val change = coin(2)!!
        assertEquals(listOf(false, true, 0), listOf(change.isConfirmed, change.isInstantLocked, change.height))
        assertTrue(coin(1)!!.isSpent)
        assertEquals(2, spender(1))
    }

    /** Rust names a lock only until the transaction is mined, so the store has to remember it. */
    @Test
    fun shouldRememberALockOnceTheTransactionIsMined() {
        seed { wallet(a, above) }
        store(a, 2, context = 1, height = 0)
        store(a, 2, context = 2, height = above)
        assertEquals(2, row(2)!!.context)

        assertEquals(emptySet<Int>(), follow(a))

        assertEquals(1, row(2)!!.context)
        assertTrue(coin(2)!!.isInstantLocked)
    }

    /** No record shows a lock that comes after the block, or in one round with it. */
    @Test
    fun shouldKeepATransactionLockedAfterItsBlockOrInOneRoundWithIt() {
        for (lockedLater in listOf(true, false)) {
            open()
            seed { wallet(a, above) }
            store(a, 2, context = 2, height = above, locks = if (lockedLater) emptyList() else listOf(2))
            if (lockedLater) {
                assertFalse(coin(2)!!.isInstantLocked)
                assertEquals(0, handler.onChangesetBegin(a))
                assertEquals(0, host.sendLocks(handler, a, listOf(txid(2))))
                assertEquals(0, handler.onChangesetEnd(a, true))
            }
            assertEquals("a mined one keeps its block", 2, row(2)!!.context)
            assertTrue(coin(2)!!.isInstantLocked)

            assertEquals(emptySet<Int>(), follow(a))
            assertEquals("locked later: $lockedLater", 1, row(2)!!.context)
        }
    }

    @Test
    fun shouldMarkOnlyTheWalletsOwnCoinsOfALockedTransaction() {
        seed { shared() }
        assertEquals(0, handler.onChangesetBegin(a))
        assertEquals(0, host.sendLocks(handler, a, listOf(txid(0x7F), txid(2))))
        assertEquals(0, handler.onChangesetEnd(a, true))
        assertEquals(listOf(true, false, false), listOf(coin(2, 0), coin(2, 1), coin(1)).map { it!!.isInstantLocked })
    }

    /** Such a transaction can have no output of the wallet's own, so its lock is all the store has. */
    @Test
    fun shouldKeepATransactionThatFundsALockedAssetLock() {
        for ((status, context) in listOf(1 to null, 2 to 1, 4 to 1)) {
            open()
            seed {
                wallet(a, above)
                tx(1, 90, a)
                tx(2, above, a, spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2)
                assetLock(2, status, a)
            }
            follow(a)
            assertEquals("status $status", context, row(2)?.context)
            assertTrue("status $status", coin(1)!!.isSpent)
        }
    }

    /** The wallet has the coins back that it spent, so its word comes first. */
    @Test
    fun shouldRemoveANamedTransactionEvenIfTheStoreKnowsItsLock() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, a, spends = listOf(out(1)))
            coin(1, 0, a, spentBy = 2)
            coin(2, 0, a, locked = true)
        }
        // One the store never had is named all the same.
        assertEquals(setOf(2, 0x7F), follow(a, removed = listOf(2, 0x7F), restored = listOf(out(1))))
        assertNull(row(2))
        assertNull(coin(2))
        assertFalse(coin(1)!!.isSpent)
    }

    /** A stub row has no height of its own: only its coin says which block it is in. */
    @Test
    fun shouldFindAReplacedTransactionByTheHeightOfItsCoin() {
        seed {
            wallet(a, above)
            tx(2, 0, stub = true)
            coin(2, 0, a, height = above)
            // Its own transaction says this one is in a block the fork keeps.
            tx(3, 95, a)
            coin(3, 0, a, height = above)
        }
        assertEquals(setOf(2), follow(a))
        assertNull(coin(2))
        assertNotNull(coin(3))
    }

    // ── Spent coins ───────────────────────────────────────────────────

    @Test
    fun shouldUnspendOnlyTheCoinsTheWalletHasBack() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, a, spends = listOf(out(1, 0), out(1, 1)))
            // Dropped before it was mined, so its spend was only a link.
            tx(4, 0, a, context = 1, spends = listOf(out(1, 2)))
            coin(1, 0, a, spentBy = 2)
            coin(1, 1, a, spentBy = 2)
            coin(1, 2, a, spentBy = 4)
            // Spent by a transaction the store never had.
            coin(1, 3, a, isSpent = true)
        }
        follow(a, removed = listOf(2, 4), restored = listOf(out(1, 0)))
        for (vout in 0..3) {
            val coin = coin(1, vout)!!
            assertEquals("output $vout", vout != 0, coin.isSpent)
            assertNull("output $vout", coin.spendingTxid)
            assertNull("output $vout", coin.spendingInputIndex)
        }
        assertEquals(listOf(0), restored(a).utxos.map { it.vout })
    }

    /** The wallet can have forgotten a settled spender, the store has not. An unconfirmed one holds nothing. */
    @Test
    fun shouldKeepACoinSpentThatASettledTransactionStillSpends() {
        seed {
            wallet(a, above)
            tx(1, 80, a)
            // Linked with its bytes never stored, claiming by its bytes alone, and unconfirmed.
            tx(5, 90, a, stub = true)
            tx(6, 0, a, context = 1, spends = listOf(out(1, 1)))
            tx(7, 0, a, spends = listOf(out(1, 2)))
            tx(2, above, a, spends = listOf(out(1, 1), out(1, 2)))
            coin(1, 0, a, spentBy = 5)
            coin(1, 1, a, spentBy = 2)
            coin(1, 2, a, spentBy = 2)
        }
        follow(a, removed = listOf(2), restored = List(3) { out(1, it) })
        assertEquals(listOf(true, true, false), List(3) { coin(1, it)!!.isSpent })
        assertEquals(5, spender(1, 0))
    }

    /** The wallet often never sees such a transaction again, so its row stays in the mempool. */
    @Test
    fun shouldKeepACoinSpentThatFundedALockedAssetLock() {
        for ((status, spent) in listOf(1 to false, 2 to true)) {
            open()
            seed {
                wallet(a, above)
                tx(1, 80, a)
                tx(3, 0, a, spends = listOf(out(1)))
                assetLock(3, status, a)
                tx(2, above, a, spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2)
            }
            follow(a, removed = listOf(2), restored = listOf(out(1)))
            assertEquals("status $status", spent, coin(1)!!.isSpent)
        }
    }

    /**
     * The parent goes back to the mempool, its locked child stays. The coin
     * between them is gone until the parent is mined again, and then links it.
     */
    @Test
    fun shouldKeepTheClaimOfAKeptTransactionOnACoinThatIsMinedAgain() {
        seed {
            wallet(a, above)
            tx(2, above, a)
            tx(3, above, a, spends = listOf(out(2)))
            coin(2, 0, a, spentBy = 3)
            coin(3, 0, a, locked = true)
        }
        assertEquals(setOf(2), follow(a, removed = listOf(2), unconfirmed = listOf(3)))
        assertNull(coin(2))
        val once = contents()
        follow(a, removed = listOf(2), unconfirmed = listOf(3))
        assertEquals("a second time changes nothing more", once, contents())

        store(a, 2, context = 2, height = above + 1)
        assertEquals(3, spender(2))
        store(a, 3, context = 2, height = above + 1, spends = listOf(out(2)))
        assertTrue(coin(2)!!.isSpent)
    }

    @Test
    fun shouldStoreATransactionOnceWhenItIsMinedAgain() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, a, spends = listOf(out(1)))
            coin(1, 0, a, spentBy = 2)
            coin(2, 0, a)
        }
        follow(a, removed = listOf(2), restored = listOf(out(1)))
        store(a, 2, context = 2, height = above + 2, spends = listOf(out(1)))
        assertEquals(listOf(listOf("2")), rows("SELECT COUNT(*) FROM transactions"))
        assertEquals(above + 2, row(2)!!.blockHeight)
        assertEquals(above + 2, coin(2)!!.height)
        assertTrue(coin(1)!!.isSpent)
        assertEquals(2, spender(1))
    }

    @Test
    fun shouldDropOnlyTheHoldsOfTransactionsThatWent() {
        seed {
            wallet(a, above)
            wallet(b, above)
            tx(1, 90, a)
            tx(2, above, a)
            // For the one that goes, for two the store does not record, and another wallet's.
            tombstone(out(0x61), 2, a, minedAt = above)
            tombstone(out(0x62), 0x71, a, minedAt = above)
            tombstone(out(0x63), 0x72, a)
            tombstone(out(0x64), 2, b, minedAt = above)
            // And one the wallet says is free.
            tombstone(out(0x65), 0x71, a, minedAt = 90)
            coin(1, 0, a, isSpent = true, heldFor = txid(2))
            coin(1, 1, a, isSpent = true, heldFor = txid(0x71))
        }
        follow(a, restored = listOf(out(0x65)))
        assertEquals(listOf(0x62, 0x63, 0x64).map { out(it).toHex() }, claims().map { it[0].toString().lowercase() })
        // A coin that is there stays spent: only the wallet can give it back.
        assertTrue(coin(1, 0)!!.isSpent)
        assertNull(coin(1, 0)!!.supersededByTxid)
        assertTrue(coin(1, 1)!!.isSpent)
        assertArrayEquals(txid(0x71), coin(1, 1)!!.supersededByTxid)
    }

    // ── Payments and heights ──────────────────────────────────────────

    @Test
    fun shouldMakeOnlySentPaymentsOfRemovedTransactionsPendingAgain() {
        seed {
            wallet(a, above)
            wallet(b, above)
            for (byte in 2..5) tx(byte, if (byte == 5) 90 else above, a)
            identity(0x31, a)
            identity(0x32, b)
            payment(2, 0x31, direction = 0, status = 1)
            payment(3, 0x31, direction = 0, status = 2)
            payment(4, 0x31, direction = 1, status = 1)
            payment(5, 0x31, direction = 0, status = 1)
            // Named by the wallet, and not in the store.
            payment(0x7F, 0x31, direction = 0, status = 1)
            payment(2, 0x32, direction = 0, status = 1)
        }
        follow(a, removed = listOf(0x7F))
        fun statuses(owner: Int) = runBlocking { db.dashpayDao().getPaymentsByOwner(txid(owner)) }
            .associate { it.txid.take(2) to it.statusRaw }
        assertEquals(mapOf("02" to 0, "03" to 2, "04" to 1, "05" to 1, "7f" to 0), statuses(0x31))
        assertEquals(mapOf("02" to 1), statuses(0x32))
    }

    /** Rust stores a payment when it records or changes one, and the whole history again for a refresh. */
    @Test
    fun shouldStoreThePaymentsRustHandsOver() {
        seed {
            wallet(a, above)
            identity(0x31, a)
        }
        fun send(status: Int, memo: String?, owner: Int = 0x31, keep: Boolean = true): Int {
            assertEquals(0, handler.onChangesetBegin(a))
            val payment = DashpayPaymentEntity(1, txid(owner), txid(0xCC), 5, 0, status, txid(2).toHex(), memo)
            assertEquals(0, host.sendPayment(handler, a, payment))
            return handler.onChangesetEnd(a, keep)
        }
        fun stored() = runBlocking { db.dashpayDao().getPaymentsByOwner(txid(0x31)) }

        assertEquals(0, send(status = 0, memo = "for pizza", keep = false))
        assertTrue("a round that fails stores nothing", stored().isEmpty())
        assertEquals(0, send(status = 0, memo = "for pizza"))
        val first = stored().single()
        assertEquals(listOf(5L, 0, 0, "for pizza"), with(first) { listOf(amountDuffs, directionRaw, statusRaw, memo) })
        assertArrayEquals(txid(0xCC), first.counterpartyIdentityId)

        Thread.sleep(5)
        assertEquals(0, send(status = 0, memo = "for pizza"))
        assertEquals("one that did not change is left alone", first.lastUpdated, stored().single().lastUpdated)
        assertEquals(0, send(status = 1, memo = null))
        val changed = stored().single()
        assertEquals(listOf(1, null, first.createdAt), listOf(changed.statusRaw, changed.memo, changed.createdAt))

        assertEquals("a payment without its owner must not be dropped", 1, send(status = 0, memo = null, owner = 0x33))
        // A fork takes the confirmation back.
        follow(a, removed = listOf(2))
        assertEquals(0, stored().single().statusRaw)
    }

    /** Rust hands its verdicts on sent payments only to a store that keeps them. */
    @Test
    fun shouldAttestPaymentsOnlyForABridgeThatStoresThem() {
        assumeTrue("needs the native library", host === NativeForkHost)
        val bit = NativePersistenceBridge.CAPABILITY_DASHPAY_PAYMENTS
        fun attests(bridge: NativePersistenceBridge) =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit
        assertTrue(attests(handler))
        assertFalse(attests(Declares(bit)))
    }

    /** The slot alone tells Rust that a store follows forks, so an inherited no-op must not get it. */
    @Test
    fun shouldFollowNoForkForABridgeThatOverridesNothing() {
        assumeTrue("needs the native library", host === NativeForkHost)
        val none = ByteArray(0)
        val bridge = Declares(PlatformWalletPersistenceHandler.CAPABILITY_ATOMIC_CHANGESETS)
        assertNull(ChainForkTestHook.nativeFollowChainFork(bridge, a, fork, none, none, none))
    }

    /** A bridge that declares [bits] and overrides no callback. */
    private class Declares(private val bits: Long) : NativePersistenceBridge() {
        override fun persistenceCapabilitiesVersion(): Int = 1
        override fun persistenceCapabilitiesBits(): Long = bits
    }

    @Test
    fun shouldLowerTheStoredHeightToTheForkAndNeverRaiseIt() {
        for ((stored, after) in listOf(above to fork, fork to fork, 40 to 40, 0 to 0)) {
            open()
            seed {
                wallet(a, stored)
                wallet(b, above)
            }
            assertEquals(emptySet<Int>(), follow(a))
            val heights = runBlocking { listOf(a, b).map { db.walletDao().getByWalletId(it)!!.syncedHeight } }
            assertEquals("stored $stored", listOf(after, above), heights)
        }
    }

    // ── Shared rows: a fork ───────────────────────────────────────────

    @Test
    fun shouldTakeOnlyTheForkingWalletsPartOfASharedTransaction() {
        seed { shared() }
        val theirs = "walletId = '${b.toHex().uppercase()}'"
        val others = contents(theirs)
        assertEquals(setOf(2), follow(a))
        assertNull(coin(2, 0))
        assertEquals("the height the other wallet will find it by", above, row(2)!!.blockHeight)
        assertEquals(others, contents(theirs))
        val ours = contents("walletId = '${a.toHex().uppercase()}'").map { it[0] }
        assertEquals("only the coin the fork keeps, with its transaction", listOf("accounting", "coin", "involved", "wallet"), ours)
        val once = contents()
        assertEquals(emptySet<Int>(), follow(a))
        assertEquals(once, contents())

        // The row goes with the last part.
        assertEquals(setOf(2), follow(b))
        assertNull(row(2))
        assertNull(coin(2, 1))
        assertTrue(claims().isEmpty())
    }

    @Test
    fun shouldKeepASharedLockedTransactionForEachWalletInItsOwnRound() {
        seed { shared(locked = true) }
        assertEquals(emptySet<Int>(), follow(a))
        assertEquals(listOf(false, true), listOf(coin(2, 0), coin(2, 1)).map { it!!.isConfirmed })
        assertEquals(emptySet<Int>(), follow(b))
        assertEquals(listOf(false, 0), coin(2, 1)!!.let { listOf(it.isConfirmed, it.height) })
        assertEquals(1, row(2)!!.context)
    }

    /** A wallet that has not scanned the replaced blocks gets no fork, so nothing later takes the block off. */
    @Test
    fun shouldTakeTheBlockOffASharedRowWhenNoOtherWalletWill() {
        for ((locked, context) in listOf(false to 0, true to 1)) {
            open()
            seed { shared(locked = locked, syncedB = fork) }
            follow(a, removed = listOf(2))
            assertEquals(listOf(context, 0), row(2)!!.let { listOf(it.context, it.blockHeight) })
            assertNull(row(2)!!.blockHash)
        }
    }

    @Test
    fun shouldShowTheReplacedBlockOnlyToTheWalletThatHasYetToFollow() {
        for ((locked, context) in listOf(false to 0, true to 1)) {
            open()
            seed { shared(locked = locked) }
            assertEquals(listOf(2, above), record(2, a))
            // Named, so it goes for this wallet even if it is locked.
            follow(a, removed = listOf(2))
            assertEquals(above, row(2)!!.blockHeight)
            assertEquals(listOf(context, 0), record(2, a))
            assertEquals(listOf(2, above), record(2, b))
        }
    }

    @Test
    fun shouldTakeTheNextRecordOfATransactionAsEvidenceAgain() {
        seed { shared() }
        follow(a, removed = listOf(2))
        store(a, 2, context = 0, height = 0, spends = listOf(out(1)))
        assertEquals(listOf(0, 0), record(2, a))
        assertEquals("the other wallet's coin is not touched", above, coin(2, 1)!!.height)

        assertEquals(setOf(2), follow(b))
        assertNull(coin(2, 1))
        assertNotNull("the first wallet has a part in it again", coin(2, 0))
        store(a, 2, context = 2, height = above + 1, spends = listOf(out(1)))
        assertEquals(listOf(2, above + 1), record(2, a))
    }

    /** A later fork must not take the block another wallet keeps for one it keeps. A lock does count. */
    @Test
    fun shouldNotLetABlockAnotherWalletKeepsHoldACoinSpent() {
        for (locked in listOf(false, true)) {
            open()
            seed { shared(locked = locked) }
            follow(a, removed = listOf(2), restored = listOf(out(1)))
            assertFalse(coin(1)!!.isSpent)
            store(a, 3, context = 2, height = 112, spends = listOf(out(1)))
            assertTrue(coin(1)!!.isSpent)
            follow(a, height = 110, removed = listOf(3), restored = listOf(out(1)))
            assertEquals("kept for the other wallet", above, row(2)!!.blockHeight)
            assertEquals("locked $locked", locked, coin(1)!!.isSpent)
        }
    }

    /** The coin links another spender, so only the row says what a kept block or a chain lock means. */
    @Test
    fun shouldKeepACoinSpentByASharedTransactionWhoseBlockTheWalletCanBelieve() {
        for ((parts, context, spent) in listOf(
            Triple(listOf(a, b), 2, true), Triple(listOf(b), 2, false), Triple(listOf(b), 3, true),
        )) {
            open()
            seed {
                wallet(a, 112)
                wallet(b, 112)
                tx(1, 90, a)
                tx(2, above, *parts.toTypedArray(), context = context, spends = listOf(out(1)))
                tx(3, 112, a, spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 3)
            }
            assertEquals(if (spent) listOf(context, above) else listOf(0, 0), record(2, a))
            follow(a, height = 110, removed = listOf(3), restored = listOf(out(1)))
            assertEquals("${parts.size} wallets, context $context", spent, coin(1)!!.isSpent)
        }
    }

    /**
     * A coin that goes leaves a claim of every wallet that recorded its
     * spender, and of no other: tagged with one that did not, another wallet's
     * block would spend the coin when it is mined again.
     */
    @Test
    fun shouldLeaveAClaimOnAGoneCoinToAWalletThatRecordedItsSpender() {
        for ((mine, other, both) in listOf(Triple(a, b, false), Triple(a, b, true), Triple(b, a, true))) {
            open()
            seed {
                wallet(a, above)
                wallet(b, above)
                tx(1, above, mine)
                tx(2, fork, *(if (both) arrayOf(mine, other) else arrayOf(other)), spends = listOf(out(1)))
                coin(1, 0, mine, spentBy = 2, isSpent = both)
                coin(2, 1, other)
            }
            follow(mine, removed = listOf(1))
            assertNull(coin(1))
            val recorders = if (both) listOf(a, b) else listOf(other)
            assertEquals(recorders.map { it.toHex() }, claims().map { it[1].toString().lowercase() })

            store(mine, 1, context = 2, height = above + 1)
            assertEquals("both $both", both, coin(1)!!.isSpent)
            // Its own record settles it either way.
            store(mine, 2, context = 2, height = above + 1, spends = listOf(out(1)), coin = false)
            assertTrue(coin(1)!!.isSpent)
            assertEquals("another wallet's claim is not this one's to erase", if (both) 0 else 1, claims().size)

            // The coin goes once more. By now both recorded the spender, and one claim is there already.
            follow(mine, removed = listOf(1), unconfirmed = listOf(2))
            assertEquals(listOf(a, b).map { it.toHex() }, claims().map { it[1].toString().lowercase() })
        }
    }

    /** The wallet's own fork leaves a transaction it never recorded, which only links its coin, alone. */
    @Test
    fun shouldNotSpendACoinInAForkOverATransactionOnlyAnotherWalletRecorded() {
        seed {
            wallet(a, above + 1)
            wallet(b, above)
            tx(1, 90, a)
            coin(1, 0, a)
        }
        store(b, 2, context = 2, height = above, spends = listOf(out(1)), vout = 1)
        assertEquals(emptySet<Int>(), follow(a))
        assertFalse(coin(1)!!.isSpent)
        assertEquals("the other wallet finds it by this", above, row(2)!!.blockHeight)
    }

    /** The other wallet recorded the spend too, but its sync height is not that far yet. */
    @Test
    fun shouldUnmarkTheCoinsOfTheOthersWhenASharedRowLosesItsBlock() {
        for (locked in listOf(false, true)) {
            open()
            seed {
                wallet(a, 95)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, above, a, b, spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2)
                // The only mark of the lock is a coin that goes.
                coin(2, 1, b, locked = locked)
            }
            follow(b, removed = listOf(2))
            assertEquals(listOf(if (locked) 1 else 0, 0), row(2)!!.let { listOf(it.context, it.blockHeight) })
            assertEquals(locked, coin(1)!!.isSpent)
            assertEquals(2, spender(1))
        }
    }

    // ── Shared rows: ordinary rounds ──────────────────────────────────

    /** Rust answers a locked record with a miss, so a mempool row goes back as it is stored. */
    @Test
    fun shouldHandBackAMempoolRecordWithItsBodyWhateverItsLock() {
        for ((stored, status, coinLocked) in listOf(
            Triple(0, 2, false), Triple(0, null, true), Triple(0, null, false), Triple(1, 2, false),
        )) {
            open()
            seed {
                wallet(a, above)
                tx(1, 90, a)
                tx(2, 0, a, context = stored, spends = listOf(out(1)))
                coin(2, 0, a, locked = coinLocked)
                status?.let { assetLock(2, it, a) }
            }
            assertEquals(listOf(stored, 0), record(2, a))
            assertArrayEquals(body(out(1)), handler.onGetCoreTxRecord(a, txid(2))!!.txBytes)
        }
    }

    /** The first wallet has yet to reach the block, so no fork of its own comes to undo that spend. */
    @Test
    fun shouldNotSpendTheCoinOfAWalletThatHasYetToReachTheBlock() {
        seed {
            wallet(a, 95)
            wallet(b, above)
            tx(1, 90, a)
            coin(1, 0, a)
        }
        store(b, 2, context = 2, height = above, spends = listOf(out(1)), vout = 1)
        assertFalse(coin(1)!!.isSpent)
        assertEquals("it comes back at the next launch", 1, restored(a).utxos.size)

        follow(b, removed = listOf(2))
        assertFalse(coin(1)!!.isSpent)
        assertEquals(listOf(0, 0), row(2)!!.let { listOf(it.context, it.blockHeight) })
        store(a, 2, context = 2, height = above, spends = listOf(out(1)), coin = false)
        assertTrue("its own record settles it", coin(1)!!.isSpent)
    }

    /** The block goes with the wallet that recorded it, however far the first one is by then. */
    @Test
    fun shouldNotSpendACoinAgainOnALateRecordOfAnotherWallet() {
        seed {
            wallet(a, above + 2)
            wallet(b, above)
            tx(1, 90, a)
            coin(1, 0, a)
        }
        store(b, 2, context = 2, height = above, spends = listOf(out(1)), vout = 1)
        follow(b, removed = listOf(2))
        assertEquals(0, row(2)!!.blockHeight)
        assertFalse(coin(1)!!.isSpent)
    }

    /** A block only another wallet recorded must not hold the link against the spender this one saw mined. */
    @Test
    fun shouldLinkACoinToTheSpenderItsOwnWalletSawMined() {
        for ((parts, linked) in listOf(listOf(b) to 3, listOf(a, b) to 2)) {
            open()
            seed {
                wallet(a, 95)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, above, *parts.toTypedArray(), spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2, isSpent = false)
            }
            store(a, 3, context = 2, height = above, spends = listOf(out(1)), coin = false)
            assertEquals(linked, spender(1))
            sweep(a, emptyList(), 0x7E, released = listOf(out(1)))
            assertTrue("${parts.size} wallets", coin(1)!!.isSpent)
        }
    }

    /** The wallet hands its coin back while the row links it to a spender. */
    @Test
    fun shouldTakeACoinBackFromASpenderOnlyAnotherWalletRecorded() {
        class Case(val parts: List<ByteArray>, val context: Int, val locked: Boolean, val spent: Boolean)
        for (case in listOf(
            Case(listOf(b), 2, false, false), Case(listOf(b), 2, true, true),
            Case(listOf(b), 3, false, true), Case(listOf(a, b), 2, false, true),
        )) {
            open()
            seed {
                wallet(a, above)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, above, *case.parts.toTypedArray(), context = case.context, spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2, isSpent = true)
                coin(2, 1, b, locked = case.locked)
            }
            store(a, 1, context = 2, height = 90)
            val message = "${case.parts.size} wallets, context ${case.context}, locked ${case.locked}"
            assertEquals(message, case.spent, coin(1)!!.isSpent)
        }
    }

    /** The accounting backfill writes a row for a mere link, so it does not say who recorded it. */
    @Test
    fun shouldNotTakeAnAccountingRowForTheWalletsOwnRecord() {
        for ((parts, spent) in listOf(listOf(b) to false, listOf(a, b) to true)) {
            open()
            seed {
                wallet(a, 95)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, above, *parts.toTypedArray(), spends = listOf(out(1)))
                coin(1, 0, a, spentBy = 2)
                account(2, a)
            }
            store(a, 1, context = 2, height = 90)
            assertEquals("${parts.size} wallets", spent, coin(1)!!.isSpent)
        }
    }

    /** A row from before accounts were recorded names none, so its link and accounting stand for a record. */
    @Test
    fun shouldTakeTheLinkOfARowWithoutAnyInvolvementForTheWalletsRecord() {
        seed {
            wallet(a, above)
            tx(1, 90, a)
            tx(2, above, spends = listOf(out(1)))
            coin(1, 0, a, spentBy = 2)
        }
        assertEquals(listOf(2, above), record(2, a))
        store(a, 1, context = 2, height = 90)
        assertTrue(coin(1)!!.isSpent)
        assertEquals(setOf(2), follow(a))
    }

    /** A coin arrives after another wallet claimed it, or holds it for a sweep, which counts for that wallet alone. */
    @Test
    fun shouldNotSpendAnArrivingCoinOnAnotherWalletsBlock() {
        for (held in listOf(false, true)) {
            for ((parts, context, settled) in listOf(
                Triple(listOf(b), 2, false), Triple(listOf(b), 3, true), Triple(listOf(a, b), 2, true),
            )) {
                val spent = settled && !held
                open()
                seed {
                    wallet(a, 95)
                    wallet(b, above)
                    tx(2, above, *parts.toTypedArray(), context = context, spends = listOf(out(1)))
                    if (held) tombstone(out(1), 2, b, minedAt = above) else claim(out(1), 2, b)
                }
                store(a, 1, context = 2, height = 90)
                val message = "held $held, ${parts.size} wallets, context $context"
                assertEquals(message, spent, coin(1)!!.isSpent)
                assertEquals(message, if (spent) 2 else null, spender(1))
                assertEquals("the other wallet keeps what is not taken", if (spent) 0 else 1, claims().size)
            }
        }
    }

    /** The hold's winner is in a block only for the wallet that recorded it. */
    @Test
    fun shouldReleaseACoinHeldForAWinnerMinedForAnotherWalletAlone() {
        for ((parts, held) in listOf(listOf(b) to false, listOf(a, b) to true)) {
            open()
            seed {
                wallet(a, above)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, above, *parts.toTypedArray(), spends = listOf(out(1)))
                coin(1, 0, a, isSpent = true, heldFor = txid(2))
            }
            sweep(a, emptyList(), 0x7E, released = listOf(out(1)))
            assertEquals("${parts.size} wallets", held, coin(1)!!.isSpent)
        }
    }

    /** Another wallet's sweep holds nothing here, however final the winner is and whoever recorded it. */
    @Test
    fun shouldNotHoldAnotherWalletsCoinWhateverTheWinner() {
        for ((parts, context) in listOf(
            listOf(b) to 1, listOf(b) to 2, listOf(b) to 3, listOf(a, b) to 2, emptyList<ByteArray>() to 0,
        )) {
            open()
            seed {
                wallet(a, 95)
                wallet(b, above)
                tx(1, 90, a)
                tx(2, 0, b, spends = listOf(out(1)))
                if (parts.isNotEmpty()) {
                    tx(3, if (context >= 2) above else 0, *parts.toTypedArray(), context = context, spends = listOf(out(1)))
                }
                coin(1, 0, a, spentBy = 2)
            }
            sweep(b, listOf(2), 3, mined = context >= 2)
            assertNull(row(2))
            val coin = coin(1)!!
            assertEquals(
                "${parts.size} wallets, context $context", listOf(false, null, null),
                listOf(coin.isSpent, coin.supersededByTxid, coin.spendingTxid),
            )
            assertEquals(1, detached(a))
        }
    }

    // ── Sweeps of a loser two wallets recorded ────────────────────────

    /**
     * 2 is the loser. 3 beat it, and took coin 1 of `A` and coin 4 of `B`. With
     * [leaves], 2 also spends coin 0x11 of `A` and coin 0x14 of `B`, which 3 did
     * not take. [recorded] are the wallets that recorded 2.
     */
    private suspend fun loser(
        aHasCoin: Boolean = true, leaves: Boolean = false, recorded: List<ByteArray> = listOf(a, b),
    ) {
        val ofA = if (leaves) listOf(1, 0x11) else listOf(1)
        val ofB = if (leaves) listOf(4, 0x14) else listOf(4)
        wallet(a, 95)
        wallet(b, 95)
        if (aHasCoin) for (byte in ofA) tx(byte, 90, a)
        for (byte in ofB) tx(byte, 90, b)
        tx(2, 0, *recorded.toTypedArray(), spends = (ofA + ofB).map { out(it) })
        for (byte in ofA) if (aHasCoin) coin(byte, 0, a, spentBy = 2) else claim(out(byte), 2, a)
        for (byte in ofB) coin(byte, 0, b, spentBy = 2)
    }

    private fun detached(id: ByteArray? = null): Int = rows(
        "SELECT hex(walletId) FROM pending_inputs WHERE spendingTransactionTxid IS NULL AND isSweptTombstone = 0",
    ).count { id == null || it[0] == id.toHex().uppercase() }

    private fun handedBack(id: ByteArray): List<Int> = restored(id).utxos.map { it.prevTxid[0].toInt() }

    /**
     * The walk through every way a sweep of a shared loser reaches the store:
     * each kind of winner, both orders of the wallets' rounds, the coin there,
     * coming in between or after both, and a restart after either round. `A`
     * knows the loser from its own record, or from a load that offered it the
     * spender of its coin which only `B` recorded. Android offers none until
     * dashpay/platform#8053. The store has to be ready for it.
     *
     * In every one: a coin the network has consumed is never handed back after
     * its wallet's own round, and one the winner left is never held.
     */
    @Test
    fun shouldNeverHandBackAConsumedCoinAfterItsWalletsOwnRound() {
        // How the winner got there, and the context in which `B` records it, if it pays `B`.
        val winners = listOf(
            Triple("mined, paying nobody here", true, null), Triple("mined, paying B", true, 2),
            Triple("in a chain-locked block, paying B", true, 3), Triple("InstantSend-locked", false, null),
        )
        var walks = 0
        for ((kind, mined, bRecords) in winners) for (order in listOf(listOf(a, b), listOf(b, a))) {
            for (coinComes in listOf("loaded", "before", "between", "after")) for (restartAfter in 0..2) {
                val walk = "$kind, ${order.first()[0]} first, coin $coinComes, restart after $restartAfter"
                walks++
                open()
                val loaded = coinComes == "loaded"
                seed {
                    loser(loaded || coinComes == "before", leaves = true, recorded = if (loaded) listOf(b) else listOf(a, b))
                }
                if (loaded) {
                    restart()
                    handler.onLoadWalletList()
                }
                val left = listOf(out(0x11), out(0x14))
                // A wallet loaded again knows only what the store has, which the loser is not any more.
                var knowsLoser = true
                val swept = ArrayList<ByteArray>()
                fun check() {
                    for (id in swept) {
                        val coin = if (id === a) 1 else 4
                        assertFalse("$walk: coin $coin", coin in handedBack(id))
                    }
                    if (coin(0x11) != null) assertTrue("$walk: A's other coin", 0x11 in handedBack(a))
                    assertTrue("$walk: B's other coin", 0x14 in handedBack(b))
                }
                for ((round, id) in order.withIndex()) {
                    val takes = listOf(out(1), out(4))
                    val context = if (id === b && bRecords != null) bRecords else 2
                    if (knowsLoser) {
                        sweep(id, listOf(2), 3, released = left, mined = mined) {
                            if (id === b && bRecords != null) put(b, 3, context, above, takes, vout = 1)
                        }
                    } else {
                        // To this wallet the winner is a plain spend of its coin, which is gone once it is mined.
                        if (!mined) store(id, 3, 1, 0, takes, coin = false)
                        store(id, 3, context, above, takes, coin = false)
                    }
                    swept += id
                    check()
                    if (restartAfter == round + 1) {
                        restart()
                        handler.onLoadWalletList()
                        if (round == 0) knowsLoser = false
                        check()
                    }
                    if (coinComes == "between" && round == 0 || coinComes == "after" && round == 1) {
                        for (byte in listOf(1, 0x11)) store(a, byte, context = 2, height = 96)
                        check()
                    }
                }
                // The wallet that forgot the loser is told nothing about the coin the winner left.
                assertEquals("$walk: claims left", if (knowsLoser) 0 else 1, detached())
                restart()
                check()
            }
        }
        assertEquals(96, walks)
    }

    /**
     * What another wallet's sweep leaves: the coin as its wallet knew it, and
     * one claim for that wallet's own sweep. The claim says nothing else.
     */
    @Test
    fun shouldLeaveAnotherWalletsCoinAsItKnewItWithAClaimThatSaysNothingElse() {
        for (winnerPaysB in listOf(false, true)) {
            open()
            seed { loser() }
            // The winner's own record takes the coin's link before the sweep looks.
            sweep(b, listOf(2), 3, mined = true) {
                if (winnerPaysB) put(b, 3, 2, above, listOf(out(1), out(4)), vout = 1)
            }
            val left = coin(1)!!
            assertEquals(listOf(false, null), listOf(left.isSpent, left.supersededByTxid))
            assertEquals("winner pays B: $winnerPaysB", 1, detached(a))
            assertEquals(1, claims().size)
            assertEquals("it does not withhold the coin", listOf(1), handedBack(a))

            // The coin is handed over once more, which does not use the claim up.
            store(a, 1, context = 2, height = 90)
            assertEquals(1, detached(a))

            // An unrelated sweep passes it by.
            seed {
                tx(5, 90, b)
                tx(6, 0, b, spends = listOf(out(5)))
                coin(5, 0, b, spentBy = 6)
            }
            sweep(b, listOf(6), 7, mined = true)
            assertEquals(1, detached(a))
            assertFalse(coin(1)!!.isSpent)

            // A release needs no more than this wallet's own word.
            sweep(a, listOf(2), 3, released = listOf(out(1)), mined = true)
            assertFalse(coin(1)!!.isSpent)
            assertEquals(0, detached())
        }

        // The other wallet sees the loser mined after all. The claim is no record of this one's.
        open()
        seed { loser() }
        sweep(b, listOf(2), 3, mined = true)
        store(b, 2, context = 2, height = above, spends = listOf(out(4)), coin = false)
        assertEquals(1, detached(a))
        assertEquals(listOf(2, above), record(2, b))
        assertEquals(listOf(0, 0), record(2, a))
    }

    /** A third wallet's sweep, and a winner that loses to another, before the coin's wallet has its round. */
    @Test
    fun shouldKeepAClaimThroughFurtherSweepsUntilTheWalletsOwn() {
        for (present in listOf(true, false)) {
            open()
            val c = ByteArray(32) { 0x0C }
            seed {
                loser(aHasCoin = present)
                wallet(c, 95)
            }
            sweep(b, listOf(2), 3, mined = true) { put(b, 3, 2, above, listOf(out(1), out(4)), vout = 1) }
            sweep(c, listOf(2), 3, mined = true)
            assertEquals(1, detached(a))
            // 3 loses to 5, which only its own block says.
            sweep(b, listOf(3), 5, mined = true)
            assertNull(row(3))
            // The coin was linked to 3 as well, so there is a claim for each.
            val losers = if (present) listOf(2, 3) else listOf(2)
            assertEquals(losers, losersOf(a))
            assertEquals(losers.size, detached())

            sweep(a, listOf(2), 5, mined = true)
            if (!present) store(a, 1, context = 2, height = 96)
            assertTrue(coin(1)!!.isSpent)
            assertArrayEquals(txid(5), coin(1)!!.supersededByTxid)
            assertEquals(losers.drop(1), losersOf(a))
        }
    }

    /** What the detached claims of a wallet name. */
    private fun losersOf(id: ByteArray): List<Int> = rows(
        "SELECT hex(spendingTxid) FROM pending_inputs WHERE spendingTransactionTxid IS NULL AND isSweptTombstone = 0 " +
            "AND walletId = X'${id.toHex()}' ORDER BY 1",
    ).map { (it[0] as String).take(2).toInt(16) }

    /**
     * The wallet knows the loser from a load alone, and its own sweep still has
     * to find the coin. Android gets there with dashpay/platform#8053, which
     * replays the unconfirmed sends of the store. Until then only the store is
     * asked, as Swift's `testShouldHoldACoinWhoseLoserItsWalletKnowsOnlyFromALoad`
     * asks through a load.
     */
    @Test
    fun shouldHoldACoinWhoseLoserItsWalletNeverRecorded() {
        for (coinFirst in listOf(true, false)) for (chained in listOf(false, true)) for (mined in listOf(true, false)) {
            val case = "coin first $coinFirst, chained $chained, mined $mined"
            open()
            seed {
                wallet(a, 95)
                wallet(b, 95)
            }
            val takes = listOf(out(1), out(4))
            if (coinFirst) store(a, 1, context = 2, height = 90)
            store(b, 2, context = 0, height = 0, spends = takes)
            if (!coinFirst) store(a, 1, context = 2, height = 90)
            if (chained) sweep(b, listOf(2), 3) { put(b, 3, 1, 0, takes, vout = 1) }
            val known = if (chained) 3 else 2
            restart()
            assertEquals(case, known, spender(1))

            sweep(b, listOf(known), 7, mined = mined)
            assertFalse(case, coin(1)!!.isSpent)
            sweep(a, listOf(known), 7, mined = mined)

            restart()
            assertEquals(case, emptyList<Int>(), handedBack(a))
            assertArrayEquals(case, txid(7), coin(1)!!.supersededByTxid)
        }
    }

    /**
     * A claim whose wallet never knew the loser says nothing: not at a load, not
     * against a release, and not to a fork. It goes with the wallet's next
     * spender of the coin, with a fork that hands the coin back, and with a
     * sweep that names the loser after all.
     */
    @Test
    fun shouldTakeNothingFromAClaimOfAWalletThatNeverKnewTheLoser() {
        for (next in listOf("record", "fork", "restoring fork", "sweep", "release")) {
            open()
            seed {
                loser(recorded = listOf(b))
                db.walletDao().upsert(db.walletDao().getByWalletId(a)!!.copy(syncedHeight = above))
            }
            sweep(b, listOf(2), 3, mined = true)
            assertEquals(next, 1, detached(a))
            restart()
            assertEquals(next, listOf(1), handedBack(a))

            when (next) {
                "record" -> store(a, 8, context = 2, height = above, spends = listOf(out(1)), coin = false)
                "fork" -> assertEquals(emptySet<Int>(), follow(a))
                "restoring fork" -> follow(a, restored = listOf(out(1)))
                "sweep" -> sweep(a, listOf(2), 3, mined = true)
                else -> {
                    // The store has the loser again, and it is locked.
                    seed { tx(2, 0, context = 1, spends = listOf(out(1), out(4))) }
                    sweep(a, emptyList(), 0x7E, released = listOf(out(1)))
                }
            }
            val spent = next == "record" || next == "sweep"
            assertEquals(next, spent, coin(1)!!.isSpent)
            assertEquals(next, next == "sweep", coin(1)!!.supersededByTxid != null)
            assertEquals(next, if (spent) emptyList() else listOf(1), handedBack(a))
            assertEquals(next, if (next == "fork" || next == "release") 1 else 0, detached(a))
        }
    }

    /** One claim per coin, loser and wallet, however many sweeps name the loser. */
    @Test
    fun shouldLeaveOneClaimForEachLoserOfACoin() {
        val c = ByteArray(32) { 0x0C }
        seed {
            loser()
            wallet(c, 95)
            // The wallet has an ordinary claim beside its coin.
            claim(out(1), 2, a)
            tx(5, 0, b, spends = listOf(out(1)))
        }
        for (id in listOf(b, c)) sweep(id, listOf(2, 5), 3)
        store(b, 2, context = 0, height = 0, spends = listOf(out(1), out(4)), coin = false)
        sweep(b, listOf(2), 3)
        assertEquals(listOf(2, 5), losersOf(a))
        assertEquals(2, claims().size)

        sweep(a, listOf(2, 5), 3)
        assertArrayEquals(txid(3), coin(1)!!.supersededByTxid)
        assertTrue(claims().isEmpty())
    }

    /**
     * The lock of an unmined winner no record names is lost with a restart
     * between the two rounds. The coin then shows as spendable until the winner
     * is mined, which its wallet records as a plain spend.
     */
    @Test
    fun shouldShowACoinOnlyUntilItsLockedWinnerIsMinedAfterARestart() {
        seed { loser() }
        sweep(b, listOf(2), 3)
        assertEquals("the wallet that swept it holds its own", emptyList<Int>(), handedBack(b))

        restart()
        assertEquals(listOf(1), handedBack(a))

        store(a, 3, context = 2, height = above, spends = listOf(out(1), out(4)), coin = false)
        assertEquals(emptyList<Int>(), handedBack(a))
        restart()
        assertEquals(emptyList<Int>(), handedBack(a))
        assertTrue(coin(1)!!.isSpent)
        assertEquals(0, detached())
    }

    /** A read that fails is no miss: the round fails and changes nothing. */
    @Test
    fun shouldFailTheSweepWhenAReadFails() {
        seed { loser() }
        sweep(b, listOf(2), 3, mined = true)
        val coins = "SELECT hex(outpoint), isSpent, hex(supersededByTxid) FROM txos ORDER BY 1"
        val before = rows(coins)
        sql("DROP TABLE pending_inputs")
        assertEquals(0, handler.onChangesetBegin(a))
        handler.onWalletChangesetTransactionsSwept(a, txid(2), 1, txid(3), ByteArray(0), 0, true, above)
        assertNotEquals(0, handler.onChangesetEnd(a, true))
        assertEquals(before, rows(coins))
    }

    /**
     * A hold an older version wrote for a coin the winner left comes free like
     * any other: with the wallet's own release, or with the coin handed over
     * once more.
     */
    @Test
    fun shouldFreeAnOldHoldOnACoinTheWinnerLeft() {
        for (released in listOf(true, false)) {
            open()
            seed {
                wallet(a, 95)
                tombstone(out(1), 3, a)
            }
            if (released) sweep(a, emptyList(), 0x7E, released = listOf(out(1)))
            store(a, 1, context = 2, height = 90)
            assertEquals(!released, coin(1)!!.isSpent)
            store(a, 1, context = 2, height = 90)
            assertEquals(listOf(1), handedBack(a))
            assertNull(coin(1)!!.supersededByTxid)
        }
    }

    /**
     * The winner did not take the coin, so another wallet's sweep holds nothing
     * there: not before a restart that keeps the wallet from its own round, and
     * not when a third wallet meets the claim that was left.
     */
    @Test
    fun shouldNotHoldACoinTheWinnerLeft() {
        val c = ByteArray(32) { 0x0C }
        for (mined in listOf(false, true)) for (present in listOf(true, false)) for (restarts in listOf(true, false)) {
            val case = "mined $mined, coin there $present, restart $restarts"
            open()
            seed {
                loser(aHasCoin = present)
                wallet(c, 95)
            }
            val released = listOf(out(1))
            sweep(b, listOf(2), 3, released, mined)
            assertEquals(case, 1, detached(a))
            if (restarts) restart()
            if (!present) store(a, 1, context = 2, height = 96)
            assertEquals(case, listOf(1), handedBack(a))

            sweep(c, listOf(2), 3, released, mined)
            assertEquals(case, listOf(1), handedBack(a))
            assertNull(case, coin(1)!!.supersededByTxid)
            assertEquals(case, 1, detached(a))

            if (!restarts) sweep(a, listOf(2), 3, released, mined)
            assertEquals(case, listOf(1), handedBack(a))
            assertEquals(case, if (restarts) 1 else 0, detached(a))
        }
    }

    /**
     * Another wallet's release is no word on a coin that is gone for its own
     * wallet, by a transaction only that one knows: a winner of its own sweep, a
     * spender it recorded, or a hold it has.
     */
    @Test
    fun shouldKeepACoinSpentThatOnlyItsOwnWalletKnowsIsGone() {
        for (how in listOf("sweep", "record", "hold")) for (mined in listOf(false, true)) {
            for (present in listOf(true, false)) {
                val case = "$how, mined $mined, coin there $present"
                open()
                seed { loser(aHasCoin = present) }
                if (how == "record") store(a, 9, context = 2, height = above, spends = listOf(out(1)), coin = false)
                if (how == "hold") {
                    seed { tx(8, 0, a, spends = listOf(out(1))) }
                    sweep(a, listOf(8), 9, mined = true)
                }
                sweep(b, listOf(2), 3, released = listOf(out(1)), mined = mined)
                if (how == "sweep") sweep(a, listOf(2), 9, mined = true)
                if (!present) store(a, 1, context = 2, height = 96)

                assertEquals(case, emptyList<Int>(), handedBack(a))
                restart()
                assertEquals(case, emptyList<Int>(), handedBack(a))
                assertTrue(case, coin(1)!!.isSpent)
            }
        }
    }

    /** The wallet's own round records the locked winner, which only links the coin, and sweeps the loser. */
    @Test
    fun shouldHoldACoinForAWinnerItsWalletRecordsInTheRoundOfItsSweep() {
        seed { loser() }
        sweep(b, listOf(2), 3, mined = true)
        sweep(a, listOf(2), 3) { put(a, 3, 1, 0, listOf(out(1), out(4)), coin = false) }
        assertTrue(coin(1)!!.isSpent)
        assertArrayEquals(txid(3), coin(1)!!.supersededByTxid)
        assertEquals(0, detached())
    }

    /** The loser comes back in a chain-locked block, and the wallet records it again. */
    @Test
    fun shouldLeaveOneLinkOrClaimWhenTheLoserComesBack() {
        for (present in listOf(true, false)) {
            open()
            seed { loser(aHasCoin = present) }
            sweep(b, listOf(2), 3, mined = true)
            assertEquals(1, detached(a))

            store(a, 2, context = 3, height = above, spends = listOf(out(1), out(4)), coin = false)

            assertEquals("no claim is detached any more", 0, detached())
            fun ours() = claims().count { it[1] == a.toHex().uppercase() }
            assertEquals("present $present", if (present) 0 else 1, ours())
            if (!present) store(a, 1, context = 2, height = 96)
            assertTrue(coin(1)!!.isSpent)
            assertEquals(2, spender(1))
            assertEquals(0, ours())
        }
    }

    /** The claim is all the store has left of the spend, so nothing but its wallet's own rounds ends it. */
    @Test
    fun shouldKeepAClaimOverARestartUntilItsWalletsOwnSweep() {
        for (coinIsThere in listOf(true, false)) {
            open()
            seed { loser(aHasCoin = coinIsThere) }
            sweep(b, listOf(2), 3, mined = true)
            restart()
            handler.onLoadWalletList()
            assertEquals("coin there: $coinIsThere", 1, detached(a))
            if (!coinIsThere) store(a, 1, context = 2, height = 96)

            sweep(a, listOf(2), 3, mined = true)

            assertFalse("coin there: $coinIsThere", 1 in handedBack(a))
            assertEquals("coin there: $coinIsThere", 0, detached())
        }
    }

    @Test
    fun shouldDeleteTheClaimsOfADeletedWallet() {
        seed { loser() }
        sweep(b, listOf(2), 3, mined = true)
        assertEquals(1, detached(a))
        runBlocking { handler.deleteWalletData(a) }
        assertEquals(0, detached())
    }

    /** A fork that drops the winner gives its wallet the coin back, and changes nothing for the other. */
    @Test
    fun shouldFollowAForkThatDropsTheWinnerOfASweep() {
        for (order in listOf(listOf(a, b), listOf(b, a), listOf(b))) {
            open()
            seed {
                loser()
                for (id in listOf(a, b)) db.walletDao().upsert(db.walletDao().getByWalletId(id)!!.copy(syncedHeight = above))
            }
            for (id in order) sweep(id, listOf(2), 3, mined = true)
            for (id in order) follow(id, restored = listOf(out(if (id === a) 1 else 4)))
            for (id in order) assertEquals(1, handedBack(id).size)
            if (order.size == 2) {
                assertTrue("nothing is left of the sweep", claims().isEmpty())
            } else {
                // The first wallet had not got there. It meets the block that came instead.
                assertEquals(1, detached(a))
                sweep(a, listOf(2), 5, mined = true)
                assertTrue(handedBack(a).isEmpty())
                assertEquals("the other one's coin stays free", listOf(4), handedBack(b))
            }
        }
    }

    /** A lock that comes after the block settles the spend for every wallet, also after a restart. */
    @Test
    fun shouldNotHandBackACoinWhoseSpenderWasLockedAfterAnotherWalletSawItMined() {
        for (locked in listOf(false, true)) {
            open()
            seed {
                wallet(a, 95)
                wallet(b, above)
                tx(1, 90, a)
                coin(1, 0, a)
            }
            store(b, 2, context = 2, height = above, spends = listOf(out(1)), vout = 1)
            assertEquals(listOf(1), handedBack(a))
            if (locked) {
                assertEquals(0, handler.onChangesetBegin(b))
                assertEquals(0, host.sendLocks(handler, b, listOf(txid(2))))
                assertEquals(0, handler.onChangesetEnd(b, true))
            }
            restart()
            assertEquals("locked $locked", if (locked) emptyList() else listOf(1), handedBack(a))
        }
    }

    /** The record of an unfinished asset lock comes back by its txid alone, and one in a block finishes it. */
    @Test
    fun shouldRestoreAnUnfinishedLocksRecordWithoutABlockTheForkTook() {
        seed {
            shared()
            assetLock(2, 1, a)
        }
        fun records() = restored(a).unresolvedAssetLockTxRecords.map { listOf(it.contextRaw, it.blockHeight, it.blockHash.size) }
        assertEquals(listOf(listOf(2, above, 32)), records())
        follow(a, removed = listOf(2))
        assertEquals(above, row(2)!!.blockHeight)
        assertEquals(listOf(listOf(0, 0, 0)), records())
    }

    // ── All or nothing ────────────────────────────────────────────────

    @Test
    fun shouldLeaveTheRowsOfTheOthersAloneWhenAWalletWithoutAPartForks() {
        val c = ByteArray(32) { 0x0C }
        for (known in listOf(true, false)) {
            open()
            seed {
                shared()
                if (known) wallet(c, above)
            }
            val before = contents("walletId IS NOT '${c.toHex().uppercase()}'")
            // A deleted wallet took its rows along, which is not a failure.
            assertEquals(setOf(2), follow(c, removed = listOf(2)))
            assertEquals(before, contents("walletId IS NOT '${c.toHex().uppercase()}'"))
        }
    }

    /** Each kind of write fails once. Nothing is stored, and nothing is reported as a failure that passes. */
    @Test
    fun shouldRollBackTheWholeForkWhenAWriteFails() {
        val writes = listOf(
            "DELETE ON txos", "UPDATE ON txos", "DELETE ON pending_inputs", "DELETE ON transaction_accounting",
            "DELETE ON transaction_account_involvements", "UPDATE ON transactions", "UPDATE ON dashpay_payments",
            "UPDATE ON wallets",
        )
        for (write in writes) {
            open()
            seed {
                shared(syncedB = fork)
                identity(0x31, a)
                payment(2, 0x31, direction = 0, status = 1)
                tombstone(out(0x61), 2, a, minedAt = above)
            }
            val before = contents()
            sql("CREATE TRIGGER fail BEFORE $write BEGIN SELECT RAISE(ABORT, 'refused'); END")
            assertEquals(write, 1, answer(a, removed = listOf(2), restored = listOf(out(1))).code)
            assertEquals(write, before, contents())

            // The same fork can still be stored.
            sql("DROP TRIGGER fail")
            assertEquals(setOf(2), follow(a, removed = listOf(2), restored = listOf(out(1))))
            assertNotEquals(before, contents())
        }
    }

    /** A read that fails is no miss: a store that hands over less gets a wrong plan. */
    @Test
    fun shouldFailTheRoundWhenAReadFails() {
        for (table in listOf("asset_locks", "transaction_accounting", "pending_inputs")) {
            open()
            seed { shared() }
            val coins = "SELECT hex(outpoint), isSpent, hex(spendingTxid) FROM txos ORDER BY 1"
            val before = rows(coins)
            sql("DROP TABLE $table")
            assertEquals(table, 1, answer(a, removed = listOf(2), restored = listOf(out(1))).code)
            assertEquals(table, before, rows(coins))
        }
    }
}
