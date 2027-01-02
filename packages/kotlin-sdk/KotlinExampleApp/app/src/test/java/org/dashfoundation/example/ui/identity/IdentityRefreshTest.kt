package org.dashfoundation.example.ui.identity

import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.example.util.Base58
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
        json: String = json(),
    ) = refreshIdentityRow(identity, network, db, refreshInWallet, { json })

    /** What `sdk.identities.fetch` returns: an identity with [keys]. */
    private fun json(balance: Int = 70, revision: Int = 5, vararg keys: String) =
        """{"balance":$balance,"revision":$revision,"publicKeys":[${keys.joinToString()}]}"""

    private fun key(id: Int, type: Int = 0, extra: String = "") =
        """{"id":$id,"purpose":0,"securityLevel":2,"contractBounds":null,"type":$type,""" +
            """"readOnly":false,"data":"AgICAg=="$extra}"""

    private suspend fun keys() = db.publicKeyDao().getByIdentityId(Base58.encode(identityId))

    @Test
    fun shouldStoreTheFetchedBalanceAndAHigherRevision() = runBlocking {
        val identity = stored()
        refresh(identity)
        assertEquals(70L to 5L, row().balance to row().revision)

        refresh(identity, json = json(balance = 60, revision = 4))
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
        refreshIdentityRow(identity, testnet, db, null, {
            db.identityDao().upsert(identity.copy(networkRaw = mainnet))
            json(keys = arrayOf(key(0)))
        })
        assertEquals(1L to 3L, row().balance to row().revision)
        assertTrue(keys().isEmpty())
    }

    @Test
    fun shouldStoreTheKeysAndUpdateThemOnTheNextRefresh() = runBlocking {
        val identity = stored()
        refresh(identity, json = json(keys = arrayOf(key(0))))
        assertEquals(listOf(0), keys().map { it.keyId })
        db.publicKeyDao().update(keys().single().copy(privateKeyKeychainIdentifier = "privkey.ab"))

        refresh(identity, json = json(keys = arrayOf(key(0, extra = ""","disabledAt":8"""), key(1))))

        assertEquals(listOf(0 to 8L, 1 to null), keys().map { it.keyId to it.disabledAt })
        assertEquals("privkey.ab", keys().first().privateKeyKeychainIdentifier)
    }

    @Test
    fun shouldStoreNothingWhenOneKeyDoesNotRead() = runBlocking {
        val identity = stored()
        val refused = assertThrows(DashSdkError.SerializationError::class.java) {
            runBlocking { refresh(identity, json = json(keys = arrayOf(key(0), key(1, type = 99)))) }
        }
        assertTrue(refused.message!!.contains("key 1 has the unknown type 99"))
        assertEquals(1L to 3L, row().balance to row().revision)
        assertTrue(keys().isEmpty())
    }

    /** A wallet found the identity while the fetch was out: its persister writes the row now. */
    @Test
    fun shouldStoreNothingWhenAWalletTookTheIdentityOver() = runBlocking {
        val identity = stored()
        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                refreshIdentityRow(identity, testnet, db, null, {
                    stored(walletId)
                    json(keys = arrayOf(key(0)))
                })
            }
        }
        assertEquals(1L to 3L, row().balance to row().revision)
        assertTrue(keys().isEmpty())
    }
}
