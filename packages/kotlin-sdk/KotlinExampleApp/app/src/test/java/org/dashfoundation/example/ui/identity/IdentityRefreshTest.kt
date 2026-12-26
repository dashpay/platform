package org.dashfoundation.example.ui.identity

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment

/** Which rows a refresh of the identity screen writes, and whom it asks. */
@RunWith(RobolectricTestRunner::class)
class IdentityRefreshTest {
    private val testnet = 1
    private val mainnet = 0
    private val identityId = ByteArray(32) { 4 }
    private val walletId = ByteArray(32) { 9 }
    private lateinit var db: DashDatabase

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(RuntimeEnvironment.getApplication())
    }

    @After
    fun tearDown() = db.close()

    private suspend fun stored(walletId: ByteArray? = null): IdentityEntity {
        walletId?.let { db.walletDao().upsert(WalletEntity(walletId = it, networkRaw = testnet)) }
        db.identityDao().upsert(
            IdentityEntity(
                identityId = identityId, balance = 1, revision = 3, networkRaw = testnet, walletId = walletId,
            ),
        )
        return row()
    }

    private suspend fun row() = db.identityDao().getByIdentityId(identityId)!!

    private suspend fun refresh(
        identity: IdentityEntity,
        network: Int = testnet,
        refreshInWallet: (suspend () -> Unit)? = null,
        json: String = """{"balance":70,"revision":5}""",
    ) = refreshIdentityRow(identity, network, db.identityDao(), refreshInWallet, { json })

    @Test
    fun shouldStoreTheFetchedBalanceAndAHigherRevision() = runBlocking {
        val identity = stored()
        refresh(identity)
        assertEquals(70L to 5L, row().balance to row().revision)

        refresh(identity, json = """{"balance":60,"revision":4}""")
        assertEquals(60L to 5L, row().balance to row().revision)
    }

    @Test
    fun shouldLeaveAWalletsIdentityToItsWallet() = runBlocking {
        val identity = stored(walletId)
        var asked = false
        refresh(identity, refreshInWallet = { asked = true })
        assertTrue(asked)
        assertEquals(1L to 3L, row().balance to row().revision)

        assertThrows(IllegalStateException::class.java) { runBlocking { refresh(identity) } }
        assertEquals(1L to 3L, row().balance to row().revision)
    }

    @Test
    fun shouldWriteNothingFromAnotherNetwork() = runBlocking {
        val identity = stored()
        assertThrows(IllegalStateException::class.java) { runBlocking { refresh(identity, network = mainnet) } }
        // The row was stored again for another network while the fetch was out.
        refreshIdentityRow(identity, testnet, db.identityDao(), null, {
            db.identityDao().upsert(identity.copy(networkRaw = mainnet))
            """{"balance":70,"revision":5}"""
        })
        assertEquals(1L to 3L, row().balance to row().revision)
    }
}
