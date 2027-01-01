package org.dashfoundation.dashsdk.services

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressesSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.persistence.legacySyncStateKey
import org.dashfoundation.dashsdk.wallet.WalletSyncEvent
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Sync-state reduction, watermark reads, and balance Flows for
 * [PlatformBalanceSyncService]. Reduction is driven directly (no native
 * handle needed); watermark + balance come from an in-memory [DashDatabase].
 */
@RunWith(RobolectricTestRunner::class)
class PlatformBalanceSyncServiceTest {

    private lateinit var db: DashDatabase
    private lateinit var service: PlatformBalanceSyncService

    private val walletId = ByteArray(32) { 3 }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        service = PlatformBalanceSyncService(db)
    }

    @After
    fun tearDown() {
        service.close()
        db.close()
    }

    private fun address(hash: Byte, balance: Long, wallet: ByteArray = walletId) = PlatformAddressEntity(
        address = "addr-$hash",
        addressType = 0,
        addressHash = ByteArray(20) { hash },
        accountIndex = 0,
        addressIndex = hash.toInt(),
        derivationPath = "m/9'/5'/17'/0'/0'/$hash",
        balance = balance,
        walletId = wallet,
    )

    @Test
    fun startsIdle() {
        assertTrue(service.state.value is PlatformBalanceSyncService.PlatformSyncState.Idle)
    }

    @Test
    fun successfulResultReducesToSynced() {
        service.reduce(
            WalletSyncEvent.PlatformAddressResult(
                walletId = walletId,
                success = true,
                foundCount = 5,
                absentCount = 1,
                checkpointHeight = 100,
                newSyncHeight = 1_234,
                newSyncTimestamp = 1_700_000_000,
                lastKnownRecentBlock = 90,
                errorMessage = null,
                passId = 1,
            ),
        )
        val state = service.state.value
        assertTrue(state is PlatformBalanceSyncService.PlatformSyncState.Synced)
        state as PlatformBalanceSyncService.PlatformSyncState.Synced
        assertEquals(1_234L, state.syncHeight)
        assertEquals(1_700_000_000L, state.syncTimestamp)
    }

    @Test
    fun failedResultReducesToError() {
        service.reduce(
            WalletSyncEvent.PlatformAddressResult(
                walletId = walletId,
                success = false,
                foundCount = 0,
                absentCount = 0,
                checkpointHeight = 0,
                newSyncHeight = 0,
                newSyncTimestamp = 0,
                lastKnownRecentBlock = 0,
                errorMessage = "boom",
                passId = 1,
            ),
        )
        val state = service.state.value
        assertTrue(state is PlatformBalanceSyncService.PlatformSyncState.Error)
        assertEquals("boom", (state as PlatformBalanceSyncService.PlatformSyncState.Error).message)
    }

    @Test
    fun errorEventReducesToError() {
        service.reduce(WalletSyncEvent.Error("fatal"))
        val state = service.state.value
        assertTrue(state is PlatformBalanceSyncService.PlatformSyncState.Error)
        assertEquals("fatal", (state as PlatformBalanceSyncService.PlatformSyncState.Error).message)
    }

    @Test
    fun eventSequenceProducesFinalSyncedState() {
        // A failure then a later success settles Synced (latest wins).
        service.reduce(
            WalletSyncEvent.PlatformAddressResult(
                walletId, false, 0, 0, 0, 0, 0, 0, "transient", 1,
            ),
        )
        assertTrue(service.state.value is PlatformBalanceSyncService.PlatformSyncState.Error)
        service.reduce(
            WalletSyncEvent.PlatformAddressResult(
                walletId, true, 3, 0, 50, 500, 1_699_000_000, 40, null, 2,
            ),
        )
        val state = service.state.value
        assertTrue(state is PlatformBalanceSyncService.PlatformSyncState.Synced)
        assertEquals(500L, (state as PlatformBalanceSyncService.PlatformSyncState.Synced).syncHeight)
    }

    @Test
    fun shouldReadTheFurthestWatermarkOfTheNetworksWallets() = runTest {
        listOf(Triple(1, 1, 0L), Triple(2, 1, 9_999L), Triple(3, 0, 20_000L)).forEach { (wallet, network, height) ->
            db.walletDao().upsert(
                WalletEntity(walletId = ByteArray(32) { wallet.toByte() }, networkRaw = network),
            )
            db.platformAddressDao().upsertSyncState(
                PlatformAddressesSyncStateEntity(
                    walletId = ByteArray(32) { wallet.toByte() },
                    networkRaw = network,
                    syncHeight = height,
                    syncTimestamp = height,
                    lastKnownRecentBlock = height,
                ),
            )
        }
        db.platformAddressDao().upsertSyncState(
            PlatformAddressesSyncStateEntity(legacySyncStateKey(1), 1, 30_000, 30_000, 30_000),
        )
        assertEquals(9_999L, db.platformAddressDao().getFurthestSyncState(1)!!.syncHeight)
    }

    @Test
    fun totalBalanceAndActiveCountReflectRoom() = runTest {
        storeWallet(walletId, Network.TESTNET)
        bind(Network.TESTNET)
        assertTotals(0, 0)

        db.platformAddressDao().upsert(address(1, 1_000))
        db.platformAddressDao().upsert(address(2, 2_500))
        db.platformAddressDao().upsert(address(3, 0)) // zero balance — excluded

        assertTotals(3_500, 2)
    }

    @Test
    fun shouldCountTheStoredPostQuantumAddressesInTheTotal() = runTest {
        storeWallet(walletId, Network.TESTNET)
        bind(Network.TESTNET)
        db.platformAddressDao().upsert(address(1, 1_000))
        db.platformP2pqkhAddressDao().upsert(p2pqkhAddress(0, 4_000))
        db.platformP2pqkhAddressDao().upsert(p2pqkhAddress(1, null)) // never proven: excluded

        assertTotals(5_000, 2)
    }

    @Test
    fun shouldCountOnlyTheWalletsOfTheBoundNetworkAndFollowASwitch() = runTest {
        storeOneFundedWalletPerNetwork()

        bind(Network.DEVNET)
        assertTotals(20_002_000, 2)

        bind(Network.TESTNET)
        assertTotals(295_130, 3)

        bind(Network.MAINNET) // no wallet there
        assertTotals(0, 0)
    }

    @Test
    fun shouldMoveAnOpenCollectorToTheNewNetwork() = runBlocking {
        storeOneFundedWalletPerNetwork()
        bind(Network.DEVNET)
        val totals = Channel<Long>(Channel.UNLIMITED)
        val counts = Channel<Int>(Channel.UNLIMITED)
        val collectors = launch {
            launch { service.totalPlatformBalance.collect(totals::send) }
            launch { service.activeAddressCount.collect(counts::send) }
        }
        suspend fun assertNext(total: Long, count: Int) = withTimeout(10_000) {
            assertEquals(total, totals.receive())
            assertEquals(count, counts.receive())
        }

        assertNext(20_002_000, 2)
        bind(Network.TESTNET)
        assertNext(295_130, 3)
        bind(Network.TESTNET) // a rebind to the same network shows nothing in between
        service.reset()
        assertNext(0, 0)
        collectors.cancel()
    }

    @Test
    fun shouldNotHandASlowCollectorTheOldNetworksTotalAfterASwitch() = runBlocking {
        storeOneFundedWalletPerNetwork()
        bind(Network.DEVNET)
        val prompt = Channel<Long>(Channel.UNLIMITED)
        val slow = Channel<Long>(Channel.UNLIMITED)
        val release = CompletableDeferred<Unit>()
        val collectors = launch {
            launch { service.totalPlatformBalance.collect(prompt::send) }
            launch {
                service.totalPlatformBalance.collect {
                    slow.send(it)
                    release.await()
                }
            }
        }
        suspend fun next(totals: Channel<Long>) = withTimeout(10_000) { totals.receive() }
        assertEquals(20_002_000L, next(prompt))
        assertEquals(20_002_000L, next(slow))

        // A devnet change while the slow collector is still busy with the first total.
        db.platformAddressDao().upsert(address(1, 30_000_000, ByteArray(32) { 5 }))
        assertEquals(30_002_000L, next(prompt))
        delay(300) // the slow collector's own query reads it too

        bind(Network.TESTNET)
        assertEquals(295_130L, next(prompt))
        release.complete(Unit)
        assertEquals(295_130L, next(slow))
        collectors.cancel()
    }

    @Test
    fun shouldReadZeroWhileNoManagerIsBound() = runTest {
        storeOneFundedWalletPerNetwork()
        assertTotals(0, 0)

        bind(Network.DEVNET)
        assertTotals(20_002_000, 2)

        service.reset()
        assertTotals(0, 0)
    }

    @Test
    fun shouldCountAWalletOnceItsNetworkIsKnown() = runTest {
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = null))
        db.platformAddressDao().upsert(address(1, 1_000))
        bind(Network.TESTNET)
        assertTotals(0, 0)

        storeWallet(walletId, Network.TESTNET)
        assertTotals(1_000, 1)
    }

    @Test
    fun shouldListTheFundedAddressesOfOneNetwork() = runTest {
        storeOneFundedWalletPerNetwork()

        suspend fun balances(network: Network) =
            db.platformAddressDao().observeNonZeroBalancesByNetwork(network.ffiValue).first().map { it.balance }
        assertEquals(listOf(20_000_000L), balances(Network.DEVNET))
        assertEquals(setOf(200_000L, 95_000L), balances(Network.TESTNET).toSet())
        assertEquals(emptyList<Long>(), balances(Network.MAINNET))
    }

    /** One devnet wallet with 20,002,000 credits and one testnet wallet with 295,130, each at both address types. */
    private suspend fun storeOneFundedWalletPerNetwork() {
        val devnetWallet = ByteArray(32) { 5 }
        storeWallet(devnetWallet, Network.DEVNET)
        // The same address in both wallets: test networks share address strings.
        db.platformAddressDao().upsert(address(1, 20_000_000, devnetWallet))
        db.platformP2pqkhAddressDao().upsert(p2pqkhAddress(0, 2_000, devnetWallet))

        storeWallet(walletId, Network.TESTNET)
        db.platformAddressDao().upsert(address(1, 200_000))
        db.platformAddressDao().upsert(address(2, 95_000))
        db.platformP2pqkhAddressDao().upsert(p2pqkhAddress(0, 130))
    }

    private suspend fun storeWallet(walletId: ByteArray, network: Network) =
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = network.ffiValue))

    /** What `configure` does with a manager of [network], which only the native library can build. */
    private fun bind(network: Network) = service.reflect(network, emptyFlow()) { false }

    private suspend fun assertTotals(credits: Long, addresses: Int) {
        assertEquals(credits, service.totalPlatformBalance.first())
        assertEquals(addresses, service.activeAddressCount.first())
    }

    private fun p2pqkhAddress(index: Long, balance: Long?, wallet: ByteArray = walletId) = PlatformP2pqkhAddressEntity(
        walletId = wallet,
        accountIndex = 0,
        keyClass = 0,
        keyType = 12,
        addressIndex = index,
        addressHash = ByteArray(32) { (index + 1).toByte() },
        balance = balance,
        createdAtMillis = 1,
        lastUpdatedMillis = 1,
    )
}
