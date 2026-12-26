package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedNoteEntity
import org.dashfoundation.dashsdk.persistence.entities.ShieldedViewingKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletManagerMetadataEntity
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Round-trip tests over the in-memory [DashDatabase] — validates the Room
 * schema (entities, FKs, converters) that transcribes the SwiftData models.
 */
@RunWith(RobolectricTestRunner::class)
class DashDatabaseTest {

    private lateinit var db: DashDatabase

    private val walletId = ByteArray(32) { 1 }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
    }

    @After
    fun tearDown() {
        db.close()
    }

    @Test
    fun ordinarySendBalanceIncludesOnlyUnspentAccountZeroNotes() = runTest {
        val dao = db.shieldedDao()
        fun note(id: Int, account: Int, value: Long, spent: Boolean = false, wallet: ByteArray = walletId) =
            ShieldedNoteEntity(
                nullifier = ByteArray(32) { id.toByte() },
                walletId = wallet,
                accountIndex = account,
                position = id.toLong(),
                cmx = ByteArray(32),
                blockHeight = 1,
                isSpent = spent,
                value = value,
                noteData = ByteArray(115),
            )
        dao.upsertNote(note(1, 0x40000000, 900))
        assertEquals(0L, dao.observeUnspentNotesByWalletAccount(walletId, 0).first().sumOf { it.value })
        dao.upsertNote(note(2, 0, 100))
        dao.upsertNote(note(3, 0, 200))
        dao.upsertNote(note(4, 1, 500))
        dao.upsertNote(note(5, 0, 700, spent = true))
        dao.upsertNote(note(6, 0, 800, wallet = ByteArray(32) { 2 }))
        assertEquals(300L, dao.observeUnspentNotesByWalletAccount(walletId, 0).first().sumOf { it.value })
        // Every account of the wallet, still without spent notes or another wallet's.
        assertEquals(1_700L, dao.observeUnspentNotesByWallet(walletId).first().sumOf { it.value })
    }

    @Test
    fun walletRoundTripsThroughUpsertAndFlow() = runTest {
        val wallet = WalletEntity(
            walletId = walletId,
            networkRaw = 1,
            name = "Test wallet",
            birthHeight = 1_000_000,
        )
        db.walletDao().upsert(wallet)

        val loaded = db.walletDao().getByWalletId(walletId)
        assertNotNull(loaded)
        assertEquals("Test wallet", loaded!!.name)
        assertEquals(1_000_000, loaded.birthHeight)

        val byNetwork = db.walletDao().observeByNetwork(1).first()
        assertEquals(1, byNetwork.size)

        // Date converter round-trip (epoch millis).
        assertEquals(wallet.createdAt.time, loaded.createdAt.time)
    }

    @Test
    fun deletingWalletCascadesToAccounts() = runTest {
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = 1))
        db.accountDao().insert(
            AccountEntity(
                walletId = walletId,
                accountType = 0,
                accountIndex = 0,
                accountTypeName = "standardBip44",
            ),
        )
        assertEquals(1, db.accountDao().observeByWallet(walletId).first().size)

        db.walletDao().deleteByWalletId(walletId)

        // FK CASCADE mirrors SwiftData's `.cascade` delete rule on accounts.
        assertTrue(db.accountDao().observeByWallet(walletId).first().isEmpty())
    }

    @Test
    fun tokenCapabilityColumnsDriveThePredicateQueries() = runTest {
        val contractId = ByteArray(32) { 7 }
        // Tokens FK-reference their contract (CASCADE), so the parent row
        // must exist first — same shape as the Swift relationship.
        db.dataContractDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.DataContractEntity(
                id = contractId,
                name = "test-contract",
                serializedContract = ByteArray(8),
                networkRaw = 1,
            ),
        )
        fun token(position: Int, mint: Boolean, paused: Boolean) = TokenEntity(
            id = ByteArray(32) { position.toByte() },
            contractId = contractId,
            position = position,
            name = "token-$position",
            baseSupply = "1000000",
            canManuallyMint = mint,
            isPaused = paused,
        )
        db.tokenDao().upsertToken(token(position = 0, mint = true, paused = false))
        db.tokenDao().upsertToken(token(position = 1, mint = false, paused = true))

        // Mirror of PersistentToken.mintableTokensPredicate().
        val mintable = db.tokenDao().observeMintableTokens().first()
        assertEquals(1, mintable.size)
        assertEquals(0, mintable[0].position)

        val byContract = db.tokenDao().observeTokensByContract(contractId).first()
        assertEquals(2, byContract.size)
    }

    @Test
    fun updatePausedChangesOnlyThePausedFlag() = runTest {
        val contractId = ByteArray(32) { 7 }
        db.dataContractDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.DataContractEntity(
                id = contractId,
                name = "test-contract",
                serializedContract = ByteArray(8),
                networkRaw = 1,
            ),
        )
        val stored = TokenEntity(
            id = ByteArray(32) { 3 },
            contractId = contractId,
            position = 0,
            name = "token-0",
            baseSupply = "1000000",
            maxSupply = "2000000",
            emergencyActionRules = "{\"rule\":1}",
            hasEmergencyActions = true,
        )
        val dao = db.tokenDao()
        dao.upsertToken(stored)

        assertEquals(1, dao.updatePaused(stored.id, true))
        val paused = dao.getTokenById(stored.id)!!
        assertTrue(paused.isPaused)
        assertEquals("2000000", paused.maxSupply)
        assertEquals("{\"rule\":1}", paused.emergencyActionRules)
        assertEquals(listOf(stored.id.toList()), dao.observePausedTokens().first().map { it.id.toList() })

        // Already paused: nothing to write.
        assertEquals(0, dao.updatePaused(stored.id, true))
        // A row that is not stored is left absent.
        assertEquals(0, dao.updatePaused(ByteArray(32) { 9 }, true))
        assertNull(dao.getTokenById(ByteArray(32) { 9 }))

        assertEquals(1, dao.updatePaused(stored.id, false))
        assertEquals(false, dao.getTokenById(stored.id)!!.isPaused)
    }

    @Test
    fun tokenBalancesRoundTripAndSortAcrossFullUnsignedRange() = runTest {
        val values = listOf(ULong.MAX_VALUE, 0uL, 1uL shl 63, Long.MAX_VALUE.toULong())
        values.forEachIndexed { index, value ->
            db.tokenDao().insertBalance(
                TokenBalanceEntity(
                    tokenId = "token-$index",
                    identityId = byteArrayOf(index.toByte()),
                    balance = UInt64Value(value),
                    networkRaw = 1,
                ),
            )
        }

        assertEquals(
            listOf(0uL, Long.MAX_VALUE.toULong(), 1uL shl 63, ULong.MAX_VALUE),
            db.tokenDao().getBalancesOrderedByAmount().map { it.balance.value },
        )
        assertEquals(
            setOf(ULong.MAX_VALUE, 1uL shl 63, Long.MAX_VALUE.toULong()),
            db.tokenDao().observeNonZeroBalances().first().map { it.balance.value }.toSet(),
        )
    }

    @Test
    fun orchardViewingKeysUpsertByWalletAndAccountWithoutCrossWalletCollisions() = runTest {
        val walletA = ByteArray(32) { 0x11 }
        val walletB = ByteArray(32) { 0x22 }
        fun key(walletId: ByteArray, account: Int, marker: Byte) =
            ShieldedViewingKeyEntity(walletId, account, ByteArray(96) { marker })

        db.shieldedDao().upsertViewingKey(key(walletA, 0, 1))
        db.shieldedDao().upsertViewingKey(key(walletA, 1, 2))
        db.shieldedDao().upsertViewingKey(key(walletB, 0, 3))
        // Same composite key replaces its row rather than creating a duplicate.
        db.shieldedDao().upsertViewingKey(key(walletA, 0, 4))

        val a = db.shieldedDao().observeViewingKeysByWallet(walletA).first()
        val b = db.shieldedDao().observeViewingKeysByWallet(walletB).first()
        assertEquals(listOf(0, 1), a.map { it.accountIndex })
        assertEquals(4.toByte(), a.first().fvkBytes.first())
        assertEquals(1, b.size)
        assertEquals(3.toByte(), b.single().fvkBytes.first())
        assertEquals(3, db.shieldedDao().getAllViewingKeys().size)
    }

    @Test
    fun orchardViewingKeyEntityRejectsMalformedFixedFields() {
        assertThrows(IllegalArgumentException::class.java) {
            ShieldedViewingKeyEntity(ByteArray(31), 0, ByteArray(96))
        }
        assertThrows(IllegalArgumentException::class.java) {
            ShieldedViewingKeyEntity(ByteArray(32), 0, ByteArray(95))
        }
        assertThrows(IllegalArgumentException::class.java) {
            ShieldedViewingKeyEntity(ByteArray(32), 0, ByteArray(97))
        }
    }

    @Test
    fun identityRoundTripsAndIsNetworkScoped() = runTest {
        val identityId = ByteArray(32) { 9 }
        db.identityDao().upsert(
            IdentityEntity(
                identityId = identityId,
                networkRaw = 1,
                balance = 42_000,
                alias = "alice",
            ),
        )

        val loaded = db.identityDao().getByIdentityId(identityId)
        assertNotNull(loaded)
        assertEquals(42_000, loaded!!.balance)
        assertEquals("alice", loaded.alias)

        assertTrue(db.identityDao().observeByNetwork(0).first().isEmpty())
        assertEquals(1, db.identityDao().observeByNetwork(1).first().size)
    }

    @Test
    fun walletManagerMetadataIsSingletonPerNetwork() = runTest {
        db.walletManagerMetadataDao().upsert(
            WalletManagerMetadataEntity(networkRaw = 1, walletCount = 2),
        )
        db.walletManagerMetadataDao().upsert(
            WalletManagerMetadataEntity(networkRaw = 1, walletCount = 3),
        )

        val row = db.walletManagerMetadataDao().getByNetwork(1)
        assertEquals(3, row!!.walletCount)
        assertEquals(1L, db.walletManagerMetadataDao().count().first())
        assertNull(db.walletManagerMetadataDao().getByNetwork(0))
    }

    @Test
    fun updateNameStampsTheNameOntoAnExistingRow() = runTest {
        // The persister writes rows without a user-facing label; the
        // manager stamps it post-create (B-M2 wallet-name persist fix,
        // ← CreateWalletView.swift's label write).
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = 1))

        val updated = db.walletDao().updateName(walletId, "Groceries", 42_000L)
        assertEquals(1, updated)

        val row = db.walletDao().getByWalletId(walletId)!!
        assertEquals("Groceries", row.name)
        assertEquals(42_000L, row.lastUpdated.time)

        // Missing row → 0 updates, no insert-by-side-effect.
        val missing = db.walletDao().updateName(ByteArray(32) { 9 }, "Nope", 1L)
        assertEquals(0, missing)
        assertEquals(1L, db.walletDao().count().first())
    }

    @Test
    fun schemaIsAtVersion30WithTheSweepHoldIndexes() = runTest {
        // The sweep-hold columns land in ONE migration (10 → 11), with the
        // two `pending_inputs` indexes the sweep's claimed-row lookup
        // (`spendingTxid`) and the end-of-round collector
        // (`walletId, isSweptTombstone, winnerMinedHeight`) rely on.
        // 11 → 12 adds the identity key usage limits columns on top,
        // 12 → 13 the contract bounds kind, 13 → 14 the token
        // once-per-identity distribution block, 14 → 15 the DashPay
        // backfill record columns on `wallets`, 15 → 16 the private
        // contact request scan state tables, 16 → 17 the asset-lock
        // operation id column and the wallet drain operations table,
        // 17 → 18 the masternode voting key check columns on `identities`,
        // 18 → 19 the masternode pro_tx_hash column on `identities`,
        // 19 → 20 the shielded recipient column on `asset_locks`,
        // 20 → 21 the DashPay profile payment address columns,
        // 21 → 22 the per-key repair record ("left unchecked" and "refused")
        // on `public_keys`, 22 → 23 the identity recipient column on
        // `asset_locks`, 23 → 24 the post-quantum Platform address table,
        // 24 → 25 the per-wallet transaction accounting table with its
        // backfill marker on `wallets`, 25 → 26 the `core_addresses` key of
        // wallet and address, 26 → 27 the identity in the `dpns_names` key,
        // 27 → 28 the Platform address recipients column on `asset_locks`,
        // 28 → 29 the tracked masternodes table, and 29 → 30 the pending
        // operation tables.
        assertEquals(30, db.openHelper.readableDatabase.version)
        val indexes = mutableSetOf<String>()
        db.openHelper.readableDatabase.query("PRAGMA index_list('pending_inputs')").use { c ->
            val nameColumn = c.getColumnIndexOrThrow("name")
            while (c.moveToNext()) indexes += c.getString(nameColumn)
        }
        assertTrue(indexes.contains("index_pending_inputs_spendingTxid"))
        assertTrue(indexes.contains("index_pending_inputs_walletId_isSweptTombstone_winnerMinedHeight"))
    }

    @Test
    fun shouldHaveThePendingOperationTablesWithTheirIndexes() = runTest {
        // Version 30 (29 → 30): the rows Rust keeps for operations whose
        // outcome it has to learn, and the keys they hold.
        fun columns(table: String): Map<String, String> {
            val seen = mutableMapOf<String, String>()
            db.openHelper.readableDatabase.query("PRAGMA table_info('$table')").use { c ->
                val name = c.getColumnIndexOrThrow("name")
                val type = c.getColumnIndexOrThrow("type")
                val notNull = c.getColumnIndexOrThrow("notnull")
                while (c.moveToNext()) {
                    seen[c.getString(name)] = c.getString(type) + if (c.getInt(notNull) == 1) " NOT NULL" else ""
                }
            }
            return seen
        }
        fun indexes(table: String): Set<String> {
            val seen = mutableSetOf<String>()
            db.openHelper.readableDatabase.query("PRAGMA index_list('$table')").use { c ->
                val name = c.getColumnIndexOrThrow("name")
                while (c.moveToNext()) seen += c.getString(name)
            }
            return seen
        }
        assertEquals(
            mapOf(
                "operationId" to "BLOB NOT NULL",
                "networkRaw" to "INTEGER NOT NULL",
                "walletId" to "BLOB NOT NULL",
                "intentKey" to "TEXT NOT NULL",
                "isOpen" to "INTEGER NOT NULL",
                "createdAt" to "INTEGER NOT NULL",
                "closedAt" to "INTEGER",
                "body" to "BLOB NOT NULL",
            ),
            columns("pending_operations"),
        )
        assertTrue(
            indexes("pending_operations").contains("index_pending_operations_networkRaw_walletId_isOpen"),
        )
        assertEquals(
            mapOf("id" to "INTEGER NOT NULL", "operationId" to "BLOB NOT NULL", "key" to "BLOB NOT NULL"),
            columns("pending_operation_gates"),
        )
        assertTrue(
            indexes("pending_operation_gates").containsAll(
                setOf("index_pending_operation_gates_operationId", "index_pending_operation_gates_key"),
            ),
        )
    }

    @Test
    fun shouldHaveNullablePaymentAddressColumnsOnBothProfileTables() = runTest {
        // Version 21 (20 → 21): a profile stored before it publishes no
        // address, so the columns are nullable BLOBs with no default.
        for (table in listOf("dashpay_profiles", "dashpay_contact_profiles")) {
            val seen = mutableSetOf<String>()
            db.openHelper.readableDatabase.query("PRAGMA table_info('$table')").use { c ->
                val name = c.getColumnIndexOrThrow("name")
                val type = c.getColumnIndexOrThrow("type")
                val notNull = c.getColumnIndexOrThrow("notnull")
                while (c.moveToNext()) {
                    val column = c.getString(name)
                    if (column !in setOf("corePaymentAddress", "platformPaymentAddress", "shieldedAddress")) continue
                    seen += column
                    assertEquals("$table.$column", "BLOB", c.getString(type))
                    assertEquals("$table.$column", 0, c.getInt(notNull))
                }
            }
            assertEquals(table, 3, seen.size)
        }
    }

    @Test
    fun shouldHaveNotNullPerKeyRepairRecordColumnsOnPublicKeys() = runTest {
        // Version 22 (21 → 22): NOT NULL with default 0, so every row stored
        // before it carries no record.
        val seen = mutableSetOf<String>()
        db.openHelper.readableDatabase.query("PRAGMA table_info('public_keys')").use { c ->
            val name = c.getColumnIndexOrThrow("name")
            val type = c.getColumnIndexOrThrow("type")
            val notNull = c.getColumnIndexOrThrow("notnull")
            val default = c.getColumnIndexOrThrow("dflt_value")
            while (c.moveToNext()) {
                val column = c.getString(name)
                if (column !in setOf("privateKeyLeftUnchecked", "privateKeyRefused")) continue
                seen += column
                assertEquals(column, "INTEGER", c.getString(type))
                assertEquals(column, 1, c.getInt(notNull))
                assertEquals(column, "0", c.getString(default))
            }
        }
        assertEquals(setOf("privateKeyLeftUnchecked", "privateKeyRefused"), seen)
    }

    @Test
    fun shouldHaveANullableContractBoundsKindColumnOnPublicKeys() = runTest {
        // Version 13 (12 → 13): nullable with no default, so a legacy row
        // reads back NULL and the restore path infers its kind.
        var found = false
        db.openHelper.readableDatabase.query("PRAGMA table_info('public_keys')").use { c ->
            val name = c.getColumnIndexOrThrow("name")
            val type = c.getColumnIndexOrThrow("type")
            val notNull = c.getColumnIndexOrThrow("notnull")
            val default = c.getColumnIndexOrThrow("dflt_value")
            while (c.moveToNext()) {
                if (c.getString(name) != "contractBoundsKind") continue
                found = true
                assertEquals("INTEGER", c.getString(type))
                assertEquals(0, c.getInt(notNull))
                assertTrue(c.isNull(default))
            }
        }
        assertTrue(found)
    }

    @Test
    fun shouldHaveANullableOncePerIdentityDistributionColumnOnTokens() = runTest {
        // Version 14 (13 → 14): nullable with no default, so a row written
        // before it reads back NULL until its block is backfilled.
        var found = false
        db.openHelper.readableDatabase.query("PRAGMA table_info('tokens')").use { c ->
            val name = c.getColumnIndexOrThrow("name")
            val type = c.getColumnIndexOrThrow("type")
            val notNull = c.getColumnIndexOrThrow("notnull")
            val default = c.getColumnIndexOrThrow("dflt_value")
            while (c.moveToNext()) {
                if (c.getString(name) != "oncePerIdentityDistribution") continue
                found = true
                assertEquals("TEXT", c.getString(type))
                assertEquals(0, c.getInt(notNull))
                assertTrue(c.isNull(default))
            }
        }
        assertTrue(found)
    }

    @Test
    fun shouldHaveNullableDashPayBackfillColumnsOnWallets() = runTest {
        // Version 15 (14 → 15): all three nullable with no default, so a
        // legacy row reads back as "no record" and native rewinds once.
        val expected = mapOf(
            "dashPayBackfillFloor" to "INTEGER",
            "dashPayBackfillRewoundFrom" to "INTEGER",
            "dashPayBackfillCovered" to "BLOB",
        )
        val found = mutableMapOf<String, String>()
        db.openHelper.readableDatabase.query("PRAGMA table_info('wallets')").use { c ->
            val name = c.getColumnIndexOrThrow("name")
            val type = c.getColumnIndexOrThrow("type")
            val notNull = c.getColumnIndexOrThrow("notnull")
            val default = c.getColumnIndexOrThrow("dflt_value")
            while (c.moveToNext()) {
                val column = c.getString(name)
                if (column !in expected) continue
                found[column] = c.getString(type)
                assertEquals(column, 0, c.getInt(notNull))
                assertTrue(column, c.isNull(default))
            }
        }
        assertEquals(expected, found)

        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = 1))
        val legacy = db.walletDao().getByWalletId(walletId)!!
        assertNull(legacy.dashPayBackfillFloor)
        assertNull(legacy.dashPayBackfillRewoundFrom)
        assertNull(legacy.dashPayBackfillCovered)

        // Same version: the nullable outbound-account marker on contact rows.
        var markerFound = false
        db.openHelper.readableDatabase.query("PRAGMA table_info('dashpay_contact_requests')").use { c ->
            val name = c.getColumnIndexOrThrow("name")
            val type = c.getColumnIndexOrThrow("type")
            val notNull = c.getColumnIndexOrThrow("notnull")
            while (c.moveToNext()) {
                if (c.getString(name) != "externalAccountReference") continue
                markerFound = true
                assertEquals("INTEGER", c.getString(type))
                assertEquals(0, c.getInt(notNull))
            }
        }
        assertTrue(markerFound)
    }

    @Test
    fun advanceChainLockHeightIsANarrowMonotonicMaxWrite() = runTest {
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = 1, name = "w", syncedHeight = 7))
        assertEquals(1, db.walletDao().advanceChainLockHeight(walletId, 500, 1L))
        assertEquals(500, db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight)
        assertEquals(1, db.walletDao().advanceChainLockHeight(walletId, 400, 2L))
        assertEquals("a stale height never lowers it", 500, db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight)
        val row = db.walletDao().getByWalletId(walletId)!!
        assertEquals("sibling columns are untouched", 7, row.syncedHeight)
        assertEquals("w", row.name)
        assertEquals(0, db.walletDao().advanceChainLockHeight(ByteArray(32) { 9 }, 1, 3L))
    }

    @Test
    fun storageCountsCoverEveryTable() = runTest {
        val counts = db.storageCountsDao()
        assertEquals(0L, counts.countWallets().first())
        assertEquals(0L, counts.countTokens().first())
        assertEquals(0L, counts.countShieldedNotes().first())
        assertEquals(0L, counts.countShieldedViewingKeys().first())

        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = 1))
        assertEquals(1L, counts.countWallets().first())
    }

    @Test
    fun shouldSetAndClearAnIdentityAliasAndNothingElse() = runTest {
        val id = ByteArray(32) { 7 }
        db.identityDao().upsert(
            IdentityEntity(identityId = id, networkRaw = 1, balance = 50, mainDpnsName = "main"),
        )

        assertEquals(1, db.identityDao().updateAlias(id, "Savings", 1))
        val named = db.identityDao().getByIdentityId(id)!!
        assertEquals("Savings", named.alias)
        assertEquals(50L, named.balance)
        assertEquals("main", named.mainDpnsName)

        assertEquals(1, db.identityDao().updateAlias(id, null, 2))
        assertNull(db.identityDao().getByIdentityId(id)!!.alias)
    }
}
