package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import java.util.Date
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.DataContractEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * `TokenDao.observeHistoryByTokenOnNetwork`: a token row's stored history
 * is returned only on the network of the token row's contract, the
 * condition the stored token list selects by.
 */
@RunWith(RobolectricTestRunner::class)
class TokenHistoryNetworkScopeTest {

    private lateinit var db: DashDatabase
    private val mainnet = 0
    private val testnet = 1
    private val testnetContract = ByteArray(32) { 1 }
    private val mainnetContract = ByteArray(32) { 2 }
    private val testnetToken = ByteArray(36) { 1 }
    private val mainnetToken = ByteArray(36) { 2 }

    @Before
    fun setUp() = runTest {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        for ((contract, network) in listOf(testnetContract to testnet, mainnetContract to mainnet)) {
            db.dataContractDao().upsert(
                DataContractEntity(id = contract, name = "c", serializedContract = ByteArray(8), networkRaw = network),
            )
        }
        db.tokenDao().upsertToken(TokenEntity(id = testnetToken, contractId = testnetContract, position = 0, name = "T", baseSupply = "1"))
        db.tokenDao().upsertToken(TokenEntity(id = mainnetToken, contractId = mainnetContract, position = 0, name = "M", baseSupply = "1"))
        event("a", testnetToken, 1_000)
        event("b", testnetToken, 2_000)
        event("c", mainnetToken, 3_000)
    }

    @After
    fun tearDown() {
        db.close()
    }

    private suspend fun event(id: String, token: ByteArray, at: Long) = db.tokenDao().upsertHistoryEvent(
        TokenHistoryEventEntity(
            id = id,
            eventType = "Mint",
            performedByIdentity = ByteArray(32),
            eventTimestamp = Date(at),
            tokenRef = token,
        ),
    )

    private suspend fun ids(token: ByteArray, network: Int) =
        db.tokenDao().observeHistoryByTokenOnNetwork(token, network).first().map { it.id }

    @Test
    fun should_return_a_token_rows_events_newest_first_on_its_contracts_network() = runTest {
        assertEquals(listOf("b", "a"), ids(testnetToken, testnet))
        assertEquals(listOf("c"), ids(mainnetToken, mainnet))
    }

    @Test
    fun should_return_nothing_for_another_networks_token_row() = runTest {
        assertEquals(emptyList<String>(), ids(testnetToken, mainnet))
        assertEquals(emptyList<String>(), ids(mainnetToken, testnet))
    }

    @Test
    fun should_return_nothing_for_a_token_row_that_is_not_stored() = runTest {
        assertEquals(emptyList<String>(), ids(ByteArray(36) { 9 }, testnet))
    }
}
