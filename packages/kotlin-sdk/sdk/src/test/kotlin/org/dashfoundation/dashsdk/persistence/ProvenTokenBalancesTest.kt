package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The rows `Sdk.persistProvenTokenBalances` writes
 * ([persistProvenTokenBalanceRows]), against an in-memory database: keyed by
 * the canonical token id, the identity and the network; updated in place;
 * linked to the stored token row and, only when it is stored, the identity.
 */
@RunWith(RobolectricTestRunner::class)
class ProvenTokenBalancesTest {

    private lateinit var db: DashDatabase
    private val contractId = ByteArray(32) { 7 }
    private val tokenRowId = ByteArray(36) { 3 }
    private val alice = ByteArray(32) { 1 }
    private val bob = ByteArray(32) { 2 }
    private val testnet = 1
    private val canonical = "TokenIdBase58"

    @Before
    fun setUp() = runTest {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        db.dataContractDao().upsert(
            DataContractEntity(id = contractId, name = "c", serializedContract = ByteArray(8), networkRaw = testnet),
        )
        db.tokenDao().upsertToken(
            TokenEntity(id = tokenRowId, contractId = contractId, position = 0, name = "T", baseSupply = "1"),
        )
    }

    @After
    fun tearDown() {
        db.close()
    }

    @Test
    fun should_create_rows_linked_to_the_stored_token_on_the_network() = runTest {
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 0, tokenRowId, listOf(alice to 5uL, bob to ULong.MAX_VALUE))

        val aliceRow = db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!
        assertEquals(5uL, aliceRow.balance.value)
        assertArrayEquals(tokenRowId, aliceRow.tokenRef)
        // Alice is not a stored identity: the foreign key stays unset.
        assertNull(aliceRow.identityRef)
        assertNotNull(aliceRow.lastSyncedAt)
        assertEquals(ULong.MAX_VALUE, db.tokenDao().getBalanceOnNetwork(canonical, bob, testnet)!!.balance.value)
    }

    @Test
    fun should_update_an_existing_row_in_place() = runTest {
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 0, tokenRowId, listOf(alice to 5uL))
        val first = db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 0, tokenRowId, listOf(alice to 9uL))
        val second = db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!
        assertEquals(first.id, second.id)
        assertEquals(9uL, second.balance.value)
        assertEquals(1, db.tokenDao().getBalancesOrderedByAmount().size)
    }

    @Test
    fun should_keep_another_networks_row_apart() = runTest {
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 0, tokenRowId, listOf(alice to 5uL))
        persistProvenTokenBalanceRows(db, canonical, 0, contractId, 0, tokenRowId, listOf(alice to 6uL))
        assertEquals(5uL, db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!.balance.value)
        assertEquals(6uL, db.tokenDao().getBalanceOnNetwork(canonical, alice, 0)!!.balance.value)
    }

    @Test
    fun should_leave_the_token_link_unset_when_no_token_row_is_stored() = runTest {
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 0, ByteArray(36) { 9 }, listOf(alice to 1uL))
        assertNull(db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!.tokenRef)
    }

    @Test
    fun should_leave_the_token_link_unset_when_the_row_is_another_token_or_network() = runTest {
        persistProvenTokenBalanceRows(db, canonical, testnet, contractId, 1, tokenRowId, listOf(alice to 1uL))
        assertNull(db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet)!!.tokenRef)
        persistProvenTokenBalanceRows(db, canonical, 0, contractId, 0, tokenRowId, listOf(bob to 1uL))
        assertNull(db.tokenDao().getBalanceOnNetwork(canonical, bob, 0)!!.tokenRef)
    }

    @Test
    fun should_write_nothing_of_a_batch_with_a_malformed_identity() = runTest {
        val failure = runCatching {
            persistProvenTokenBalanceRows(
                db, canonical, testnet, contractId, 0, tokenRowId, listOf(alice to 1uL, ByteArray(31) to 2uL),
            )
        }.exceptionOrNull()
        assertTrue(failure is IllegalArgumentException)
        assertNull(db.tokenDao().getBalanceOnNetwork(canonical, alice, testnet))
    }
}
