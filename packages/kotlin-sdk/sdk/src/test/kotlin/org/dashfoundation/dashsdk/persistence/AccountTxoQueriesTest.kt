package org.dashfoundation.dashsdk.persistence

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * One account's outputs and transactions, over the rows the changeset callbacks write: they
 * file an output by its address and leave its account link null.
 */
@RunWith(RobolectricTestRunner::class)
class AccountTxoQueriesTest {

    private val context: Context = ApplicationProvider.getApplicationContext()
    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 1 }
    private val noIdentity = ByteArray(32)
    private val funding = ByteArray(32) { 3 }
    private val spending = ByteArray(32) { 4 }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(context)
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined, storeRules = GoldenStoreRules)
        assertEquals(0, handler.onPersistWalletMetadata(walletId, 1, ByteArray(32) { 9 }, 0))
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun round(block: () -> Unit) {
        assertEquals(0, handler.onChangesetBegin(walletId))
        block()
        assertEquals(0, handler.onChangesetEnd(walletId, true))
    }

    private fun account(index: Int) = assertEquals(
        0,
        handler.onWalletChangesetAccountBegin(
            walletId, index, 0, 0, 0, 0, noIdentity, noIdentity, 0, false, 0, false,
        ),
    )

    private fun address(index: Int, address: String) = assertEquals(
        0,
        handler.onPersistAccountAddressPoolEntry(
            walletId, 0, 0, index, 0, 0, noIdentity, noIdentity,
            0, ByteArray(33), true, 0, 0, false, address, "m/0",
        ),
    )

    private fun output(txid: ByteArray, vout: Int, address: String) = assertEquals(
        0,
        handler.onWalletChangesetUtxoAdded(
            walletId, txid, vout, 1_000L + vout, address, ByteArray(25), 7, false, true, false, false,
        ),
    )

    /** A transaction Rust filed under account [index], spending [inputs]. */
    private fun transaction(txid: ByteArray, index: Int, vararg inputs: ByteArray) = assertEquals(
        0,
        handler.onWalletChangesetTransaction(
            walletId = walletId, txid = txid, txData = byteArrayOf(1), context = 2,
            blockHeight = 7, blockHash = ByteArray(32) { 5 }, blockTimestamp = 0,
            direction = 0, transactionType = "Standard", transactionTypeKind = 0,
            netAmount = 0, fee = 0, hasFee = false, label = "", firstSeen = 100,
            inputOutpoints = inputs.fold(ByteArray(0)) { packed, outpoint -> packed + outpoint },
            inputOutpointCount = inputs.size,
            accountTypeTag = 0, accountStandardTag = 0, accountIndex = index,
            accountRegistrationIndex = 0, accountKeyClass = 0,
            accountUserIdentityId = noIdentity, accountFriendIdentityId = noIdentity,
            blockPosition = 0, hasBlockPosition = false,
        ),
    )

    private suspend fun accountId(index: Int) =
        db.accountDao().observeByWallet(walletId).first().single { it.accountIndex == index }.id

    private suspend fun outputsOf(index: Int) =
        db.txoDao().observeByAccount(walletId, accountId(index)).first().map { it.vout }.sorted()

    private suspend fun transactionsOf(index: Int) =
        db.transactionDao().countAccountTransactions(walletId, accountId(index)).first()

    @Test
    fun shouldListTheOutputsPaidToTheAccountsAddresses() = runTest {
        round {
            account(0)
            account(1)
            address(0, "yFirst")
            address(1, "ySecond")
            output(funding, 0, "yFirst")
            output(funding, 1, "ySecond")
        }
        // The stored rows have no link, as on every device in use
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(funding, 0))!!.accountId)

        assertEquals(listOf(0), outputsOf(0))
        assertEquals(listOf(1), outputsOf(1))
        assertEquals(1, transactionsOf(0))
    }

    /** The output is stored before its address, so it has no address link either. */
    @Test
    fun shouldListAnOutputStoredBeforeItsAddress() = runTest {
        round {
            account(0)
            output(funding, 0, "yLate")
        }
        assertEquals(emptyList<Int>(), outputsOf(0))
        round { address(0, "yLate") }
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(funding, 0))!!.coreAddressId)

        assertEquals(listOf(0), outputsOf(0))
    }

    @Test
    fun shouldFollowTheExplicitLinkBeforeTheAddress() = runTest {
        round {
            account(0)
            account(1)
            address(0, "yFirst")
            output(funding, 0, "yFirst")
        }
        val row = db.txoDao().getByOutpoint(makeOutpoint(funding, 0))!!
        db.txoDao().upsert(row.copy(accountId = accountId(1)))

        assertEquals(emptyList<Int>(), outputsOf(0))
        assertEquals(listOf(0), outputsOf(1))
    }

    @Test
    fun shouldCountEachTransactionTheAccountHasAPartInOnce() = runTest {
        round {
            account(0)
            account(1)
            address(0, "yFirst")
            transaction(funding, 0)
            output(funding, 0, "yFirst")
            output(funding, 1, "yFirst")
        }
        assertEquals(1, transactionsOf(0))
        // Filed under account 1 but spending account 0's coin: both have a part in it
        round { transaction(spending, 1, makeOutpoint(funding, 0)) }

        assertEquals(2, transactionsOf(0))
        // Account 1 has no output at all
        assertEquals(1, transactionsOf(1))
        assertEquals(listOf(0, 1), outputsOf(0))
    }
}
