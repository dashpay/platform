package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * In-memory Room tests of the network scope of an identity's stored DPNS
 * names ([org.dashfoundation.dashsdk.persistence.dao.DpnsNameDao]). The
 * database is shared by the managers of every network, and the name table is
 * keyed by network, so one identity row can own rows of two networks: a
 * manager's read returns only its own network's rows.
 */
@RunWith(RobolectricTestRunner::class)
class DpnsNameDaoNetworkScopeTest {

    private lateinit var db: DashDatabase

    private val identityId = ByteArray(32) { 7 }
    private val testnet = Network.TESTNET.ffiValue
    private val devnet = Network.DEVNET.ffiValue

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
    }

    @After
    fun tearDown() {
        db.close()
    }

    private suspend fun name(networkRaw: Int, label: String, isOwned: Boolean = true) {
        db.dpnsNameDao().upsert(
            DpnsNameEntity(
                networkRaw = networkRaw,
                label = label,
                normalizedLabel = label.lowercase(),
                identityId = identityId,
                isOwned = isOwned,
            ),
        )
    }

    @Test
    fun shouldReturnOnlyTheNamesTheIdentityOwnsOnTheGivenNetwork() = runTest {
        db.identityDao().upsert(IdentityEntity(identityId = identityId, networkRaw = testnet))
        name(testnet, "alice")
        name(testnet, "departed", isOwned = false)
        name(devnet, "bob")

        assertEquals(
            listOf("alice"),
            db.dpnsNameDao().observeByIdentity(identityId, testnet).first().map { it.label },
        )
        assertEquals(
            listOf("bob"),
            db.dpnsNameDao().observeByIdentity(identityId, devnet).first().map { it.label },
        )
        assertEquals(
            emptyList<String>(),
            db.dpnsNameDao().observeByIdentity(identityId, Network.MAINNET.ffiValue).first().map { it.label },
        )
    }

    @Test
    fun shouldScopeTheMarketplaceRowsOfTheIdentityToTheGivenNetwork() = runTest {
        db.identityDao().upsert(IdentityEntity(identityId = identityId, networkRaw = testnet))
        name(testnet, "alice")
        name(testnet, "departed", isOwned = false)
        name(devnet, "bob")

        assertEquals(
            listOf("alice", "departed"),
            db.dpnsNameDao().observeMarketplaceByIdentity(identityId, testnet).first().map { it.label },
        )
        assertEquals(
            listOf("bob"),
            db.dpnsNameDao().observeMarketplaceByIdentity(identityId, devnet).first().map { it.label },
        )
    }
}
