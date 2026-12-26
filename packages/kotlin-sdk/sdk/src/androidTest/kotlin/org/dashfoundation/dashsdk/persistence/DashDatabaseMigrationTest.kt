package org.dashfoundation.dashsdk.persistence

import android.database.SQLException
import androidx.room.testing.MigrationTestHelper
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Migration tests over the exported schemas (`sdk/schemas`, wired as
 * androidTest assets). Each test creates the database at the FROM
 * version, seeds representative rows, runs the migration under test, and
 * lets [MigrationTestHelper] validate the migrated schema byte-for-byte
 * against the exported TO-version JSON — catching any drift between the
 * hand-written SQL in [DashDatabase] and what Room generates.
 */
@RunWith(AndroidJUnit4::class)
class DashDatabaseMigrationTest {

    @get:Rule
    val helper = MigrationTestHelper(
        InstrumentationRegistry.getInstrumentation(),
        DashDatabase::class.java,
    )

    private val dbName = "migration-test.db"

    /**
     * v2 → v3 adds the `dashpay_contact_profiles` and `dashpay_payments`
     * tables (additive — no reshapes). Pre-existing v2 data must survive
     * untouched and the new tables must accept rows keyed by their
     * compound PKs.
     */
    @Test
    fun migrate2To3AddsContactProfileAndPaymentTables() {
        helper.createDatabase(dbName, 2).apply {
            // Seed a v2 wallet + identity so FK targets exist post-migration.
            execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (x'01', x'02', 1, 'w', 0, 0, 0, 0, 0, 0)",
            )
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "createdAt, lastUpdated, networkRaw, identityIndex) " +
                    "VALUES (x'0A', 0, 0, 1, 'User', 0, 0, 1, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 3, true, DashDatabase.MIGRATION_2_3)

        // Pre-existing rows survived.
        db.query("SELECT COUNT(*) FROM identities").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(1, c.getInt(0))
        }
        // The new tables accept rows under their compound keys.
        db.execSQL(
            "INSERT INTO dashpay_contact_profiles (networkRaw, ownerIdentityId, " +
                "contactIdentityId, checkedAtMs, createdAt, lastUpdated) " +
                "VALUES (1, x'0A', x'0B', 123, 0, 0)",
        )
        db.execSQL(
            "INSERT INTO dashpay_payments (networkRaw, ownerIdentityId, " +
                "counterpartyIdentityId, amountDuffs, directionRaw, statusRaw, txid, " +
                "createdAt, lastUpdated) VALUES (1, x'0A', x'0B', 5, 0, 1, 'ab', 0, 0)",
        )
        db.query("SELECT COUNT(*) FROM dashpay_contact_profiles").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(1, c.getInt(0))
        }
        db.query("SELECT COUNT(*) FROM dashpay_payments").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(1, c.getInt(0))
        }
        db.close()
    }

    /**
     * v3 → v4 rebuilds `platform_addresses` onto the composite
     * `(walletId, address)` primary key with per-wallet `addressHash`
     * uniqueness. Legacy rows must survive the create-copy-drop-rename
     * verbatim, and the reshaped table must accept the previously
     * impossible case: two wallets holding the SAME address/hash (same
     * seed imported twice) — while still rejecting a duplicate within
     * one wallet.
     */
    @Test
    fun migrate3To4ScopesPlatformAddressesByWallet() {
        helper.createDatabase(dbName, 3).apply {
            execSQL(
                "INSERT INTO platform_addresses (address, addressType, addressHash, " +
                    "publicKey, accountIndex, addressIndex, derivationPath, isUsed, " +
                    "balance, nonce, firstSeenHeight, lastSeenHeight, walletId, " +
                    "createdAt, lastUpdated, accountId) " +
                    "VALUES ('dash1a', 0, x'AA', x'', 0, 0, 'm/9h/1h/17h/0h/0h/0', 0, " +
                    "42, 0, 0, 0, x'01', 0, 0, NULL)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 4, true, DashDatabase.MIGRATION_3_4)

        // The legacy row survived the rebuild with its data intact.
        db.query("SELECT balance FROM platform_addresses WHERE address = 'dash1a'").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(42, c.getInt(0))
        }
        // A second wallet may now hold the same address + hash…
        db.execSQL(
            "INSERT INTO platform_addresses (address, addressType, addressHash, " +
                "publicKey, accountIndex, addressIndex, derivationPath, isUsed, " +
                "balance, nonce, firstSeenHeight, lastSeenHeight, walletId, " +
                "createdAt, lastUpdated, accountId) " +
                "VALUES ('dash1a', 0, x'AA', x'', 0, 0, 'm/9h/1h/17h/0h/0h/0', 0, " +
                "7, 0, 0, 0, x'02', 0, 0, NULL)",
        )
        db.query("SELECT COUNT(*) FROM platform_addresses WHERE address = 'dash1a'").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(2, c.getInt(0))
        }
        // …but the same wallet still can't hold the address twice.
        try {
            db.execSQL(
                "INSERT INTO platform_addresses (address, addressType, addressHash, " +
                    "publicKey, accountIndex, addressIndex, derivationPath, isUsed, " +
                    "balance, nonce, firstSeenHeight, lastSeenHeight, walletId, " +
                    "createdAt, lastUpdated, accountId) " +
                    "VALUES ('dash1a', 0, x'BB', x'', 0, 0, '', 0, 0, 0, 0, 0, " +
                    "x'01', 0, 0, NULL)",
            )
            org.junit.Assert.fail("expected a (walletId, address) PK violation")
        } catch (_: android.database.sqlite.SQLiteConstraintException) {
            // expected
        }
        db.close()
    }

    /**
     * v4 → v5 converts every signed INTEGER raw-bit pattern into a fixed
     * big-endian BLOB. The conversion must be lossless and BLOB ordering must
     * match unsigned numeric ordering across the sign-bit boundary.
     */
    @Test
    fun migrate4To5PreservesFullUnsignedTokenBalances() {
        helper.createDatabase(dbName, 4).apply {
            listOf(
                "zero" to 0L,
                "signed-max" to Long.MAX_VALUE,
                "high-half" to Long.MIN_VALUE,
                "unsigned-max" to -1L,
            ).forEachIndexed { index, (tokenId, rawBits) ->
                execSQL(
                    "INSERT INTO token_balances (tokenId, identityId, balance, frozen, " +
                        "createdAt, lastUpdated, networkRaw) VALUES (?, ?, ?, 0, 0, 0, 1)",
                    arrayOf(tokenId, byteArrayOf(index.toByte()), rawBits),
                )
            }
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 5, true, DashDatabase.MIGRATION_4_5)
        val expected = listOf(
            "zero" to 0uL,
            "signed-max" to Long.MAX_VALUE.toULong(),
            "high-half" to (1uL shl 63),
            "unsigned-max" to ULong.MAX_VALUE,
        )
        db.query("SELECT tokenId, balance, typeof(balance) FROM token_balances ORDER BY balance").use { c ->
            var index = 0
            while (c.moveToNext()) {
                assertEquals(expected[index].first, c.getString(0))
                assertEquals(expected[index].second, UInt64Value.fromBigEndianBytes(c.getBlob(1)).value)
                assertEquals("blob", c.getString(2))
                index += 1
            }
            assertEquals(expected.size, index)
        }
        db.query(
            "SELECT COUNT(*) FROM token_balances " +
                "WHERE balance != X'0000000000000000'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(3, c.getInt(0))
        }
        db.close()
    }

    @Test
    fun migrate5To6AddsOrchardViewingKeys() {
        helper.createDatabase(dbName, 5).close()

        val db = helper.runMigrationsAndValidate(dbName, 6, true, DashDatabase.MIGRATION_5_6)
        db.execSQL(
            "INSERT INTO shielded_viewing_keys " +
                "(walletId, accountIndex, fvkBytes, lastUpdated) VALUES (?, 7, ?, 123)",
            arrayOf(ByteArray(32) { 1 }, ByteArray(96) { 2 }),
        )
        db.query(
            "SELECT accountIndex, length(fvkBytes), lastUpdated " +
                "FROM shielded_viewing_keys",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(7, c.getInt(0))
            assertEquals(96, c.getInt(1))
            assertEquals(123L, c.getLong(2))
        }
        db.close()
    }

    @Test
    fun migrate6To7AddsProviderTransactionMembershipAndBlockPosition() {
        helper.createDatabase(dbName, 6).apply {
            execSQL(
                "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                    "blockHash, blockTimestamp, direction, transactionType, " +
                    "transactionTypeKind, netAmount, fee, label, firstSeen, createdAt, " +
                    "lastUpdated) VALUES (x'11', x'22', 2, 10, x'33', 20, 0, " +
                    "'Provider', 2, 0, NULL, '', 30, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 7, true, DashDatabase.MIGRATION_6_7)
        db.query(
            "SELECT blockPosition, hasBlockPosition FROM transactions WHERE txid = x'11'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(0))
            assertEquals(0, c.getInt(1))
        }
        // Safe upgrade policy: v6 has no typed account involvement. Do not
        // guess from raw payload bytes or TXOs in SQL. v5/v6 were unreleased;
        // developer databases acquire exact rows when Core resync replays the
        // callback with Rust's enclosing typed account tuple.
        db.query("SELECT COUNT(*) FROM transaction_account_involvements").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(0))
        }
        db.execSQL(
            "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                "VALUES (x'01', x'02', 1, 'w', 0, 0, 0, 0, 0, 0)",
        )
        db.execSQL(
            "INSERT INTO accounts (walletId, accountType, accountIndex, accountTypeName, " +
                "balanceConfirmed, balanceUnconfirmed, externalHighestUsed, internalHighestUsed, " +
                "standardTag, registrationIndex, keyClass, userIdentityId, friendIdentityId, " +
                "createdAt, lastUpdated) VALUES (x'01', 9, 7, 'providerOwnerKeys', " +
                "0, 0, -1, -1, 0, 0, 0, x'', x'', 0, 0)",
        )
        db.execSQL(
            "INSERT INTO transaction_account_involvements (transactionTxid, accountId) " +
                "SELECT x'11', id FROM accounts WHERE walletId = x'01'",
        )
        db.query("SELECT COUNT(*) FROM transaction_account_involvements").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(1, c.getInt(0))
        }
        db.close()
    }

    /**
     * v7 → v8 adds the nullable derivation-breadcrumb columns on
     * `public_keys` (dashpay/platform#4060 finding 5). Pre-existing rows
     * must survive with NULL breadcrumbs (unknown — back-filled by the next
     * persist of each key), and new rows must accept explicit values.
     */
    @Test
    fun migrate7To8AddsDerivationBreadcrumbColumns() {
        helper.createDatabase(dbName, 7).apply {
            execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (x'01', x'02', 1, 'w', 0, 0, 0, 0, 0, 0)",
            )
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "createdAt, lastUpdated, networkRaw, identityIndex, walletId) " +
                    "VALUES (x'0A', 0, 0, 1, 'User', 0, 0, 1, 0, x'01')",
            )
            execSQL(
                "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                    "publicKeyData, identityId, createdAt, identityIdData) " +
                    "VALUES (0, '0', '0', '0', 0, x'02AB', 'id-base58', 0, x'0A')",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 8, true, DashDatabase.MIGRATION_7_8)

        // Pre-existing rows survive with NULL breadcrumbs.
        db.query(
            "SELECT derivationIdentityIndex, derivationKeyIndex FROM public_keys WHERE keyId = 0",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(c.isNull(0))
            assertTrue(c.isNull(1))
        }
        // New rows accept explicit breadcrumbs.
        db.execSQL(
            "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                "publicKeyData, identityId, createdAt, identityIdData, " +
                "derivationIdentityIndex, derivationKeyIndex) " +
                "VALUES (1, '0', '0', '0', 0, x'02CD', 'id-base58', 0, x'0A', 3, 5)",
        )
        db.query(
            "SELECT derivationIdentityIndex, derivationKeyIndex FROM public_keys WHERE keyId = 1",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(3, c.getInt(0))
            assertEquals(5, c.getInt(1))
        }
        db.close()
    }

    /**
     * v8 → v9 adds the DIP-13 `invitations` table (additive). The new table
     * must accept a row under its `outPointHex` primary key, reject a
     * duplicate outpoint (upsert-in-place semantics rely on the PK), and
     * default nothing — every column is NOT NULL by schema.
     */
    @Test
    fun migrate8To9AddsInvitationsTable() {
        helper.createDatabase(dbName, 8).close()

        val db = helper.runMigrationsAndValidate(dbName, 9, true, DashDatabase.MIGRATION_8_9)
        db.execSQL(
            "INSERT INTO invitations (outPointHex, rawOutPoint, walletId, " +
                "fundingIndexRaw, amountDuffs, expiryUnix, createdAtSecs, hasInviter, " +
                "statusRaw, reclaimInFlight, createdAt, updatedAt) " +
                "VALUES ('aa:1', x'AB', x'01', 0, 3000000, 10, 5, 1, 0, 0, 0, 0)",
        )
        db.query(
            "SELECT amountDuffs, statusRaw, reclaimInFlight FROM invitations " +
                "WHERE outPointHex = 'aa:1'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(3_000_000L, c.getLong(0))
            assertEquals(0, c.getInt(1))
            assertEquals(0, c.getInt(2))
        }
        try {
            db.execSQL(
                "INSERT INTO invitations (outPointHex, rawOutPoint, walletId, " +
                    "fundingIndexRaw, amountDuffs, expiryUnix, createdAtSecs, hasInviter, " +
                    "statusRaw, reclaimInFlight, createdAt, updatedAt) " +
                    "VALUES ('aa:1', x'AB', x'01', 0, 1, 1, 1, 0, 0, 0, 0, 0)",
            )
            org.junit.Assert.fail("expected an outPointHex PK violation")
        } catch (_: android.database.sqlite.SQLiteConstraintException) {
            // expected
        }
        db.close()
    }

    /** v9 labels remain owned/unlisted and gain nullable marketplace ids. */
    @Test
    fun migrate9To10AddsDpnsMarketplaceState() {
        val legacy = helper.createDatabase(dbName, 9)
        legacy.execSQL(
            "INSERT INTO identities (identityId, networkRaw, balance, revision, identityIndex, " +
                "isLocal, identityType, createdAt, lastUpdated) " +
                "VALUES (x'01', 1, 0, 0, 0, 1, 'user', 0, 0)",
        )
        legacy.execSQL(
            "INSERT INTO dpns_names (networkRaw, label, normalizedLabel, parentDomainName, " +
                "normalizedParentDomainName, acquiredAt, identityId, createdAt, lastUpdated) " +
                "VALUES (1, 'Alice', 'a11ce', 'dash', 'dash', 42, x'01', 0, 0)",
        )
        legacy.close()

        val db = helper.runMigrationsAndValidate(dbName, 10, true, DashDatabase.MIGRATION_9_10)
        db.query(
            "SELECT documentId, isOwned, priceCredits, saleStatusRaw, " +
                "counterpartyIdentityId, documentCreatedAtMs, documentUpdatedAtMs, " +
                "documentTransferredAtMs, marketplaceUpdatedAt FROM dpns_names",
        ).use { cursor ->
            assertTrue(cursor.moveToFirst())
            assertTrue(cursor.isNull(0))
            assertEquals(1, cursor.getInt(1))
            assertTrue(cursor.isNull(2))
            assertEquals(0, cursor.getInt(3))
            assertTrue(cursor.isNull(4))
            assertEquals(0L, cursor.getLong(5))
            assertEquals(0L, cursor.getLong(6))
            assertEquals(0L, cursor.getLong(7))
            assertEquals(0L, cursor.getLong(8))
        }
        db.close()
    }

    /**
     * v10 → v11 adds the four sweep-hold columns — `txos.supersededByTxid`
     * (nullable), `pending_inputs.isSweptTombstone` (defaulted `false`),
     * `pending_inputs.winnerMinedHeight` (nullable) and
     * `wallets.lastAppliedChainLockHeight` (nullable) — plus the two
     * `pending_inputs` indexes the sweep lookup and the collector use. All
     * additive. Pre-existing rows in each table must survive and read back
     * with the new columns at their defaults (an unstamped, non-tombstone
     * row is never collected; a wallet with no chainlock height has no
     * finality boundary), the nullable columns must accept an explicit
     * value on write, and `runMigrationsAndValidate` pins the indexes
     * against the exported 11.json.
     */
    @Test
    fun migrate10To11AddsSweepHoldColumnsAndIndexes() {
        val legacy = helper.createDatabase(dbName, 10)
        legacy.execSQL(
            "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                "VALUES (x'01', x'02', 1, 'w', 0, 0, 0, 0, 0, 0)",
        )
        legacy.execSQL(
            "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                "blockTimestamp, blockPosition, hasBlockPosition, direction, " +
                "transactionType, transactionTypeKind, netAmount, label, firstSeen, " +
                "createdAt, lastUpdated) " +
                "VALUES (x'02', x'00', 0, 0, 0, 0, 0, 0, 'Standard', 0, 0, '', 0, 0, 0)",
        )
        legacy.execSQL(
            "INSERT INTO txos (outpoint, vout, amount, address, scriptPubKey, height, " +
                "isCoinbase, isConfirmed, isInstantLocked, isLocked, isSpent, createdAt, " +
                "lastUpdated, walletId, txid) " +
                "VALUES (x'0201', 1, 1000, 'y', x'00', 0, 0, 0, 0, 0, 0, 0, 0, x'01', x'02')",
        )
        legacy.execSQL(
            "INSERT INTO pending_inputs (outpoint, inputIndex, spendingTxid, walletId, " +
                "createdAt) VALUES (x'0301', 0, x'02', x'01', 0)",
        )
        legacy.close()

        val db = helper.runMigrationsAndValidate(dbName, 11, true, DashDatabase.MIGRATION_10_11)
        db.query("SELECT supersededByTxid FROM txos WHERE outpoint = x'0201'").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(c.isNull(0))
        }
        db.query(
            "SELECT isSweptTombstone, winnerMinedHeight FROM pending_inputs WHERE outpoint = x'0301'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(0))
            assertTrue("pre-migration rows read back unstamped", c.isNull(1))
        }
        db.query("SELECT lastAppliedChainLockHeight FROM wallets WHERE walletId = x'01'").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue("pre-migration wallets have no chainlock height on record", c.isNull(0))
        }
        db.execSQL(
            "INSERT INTO pending_inputs (outpoint, inputIndex, spendingTxid, " +
                "walletId, createdAt, isSweptTombstone, winnerMinedHeight) " +
                "VALUES (x'07', 0, x'05', x'01', 0, 1, 1234)",
        )
        db.query(
            "SELECT isSweptTombstone, winnerMinedHeight FROM pending_inputs WHERE outpoint = x'07'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(1, c.getInt(0))
            assertEquals(1234, c.getInt(1))
        }
        db.execSQL("UPDATE wallets SET lastAppliedChainLockHeight = 4321 WHERE walletId = x'01'")
        db.query("SELECT lastAppliedChainLockHeight FROM wallets WHERE walletId = x'01'").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(4321, c.getInt(0))
        }
        db.close()
    }

    /**
     * v11 -> v12 adds the identity key usage limits (protocol version 14):
     * `totalBudget` and `expiresAt` on `public_keys`, both nullable. A key
     * persisted before the migration reads back without limits, and a limited
     * key written afterwards keeps both values, so a restored key keeps the
     * limits it was registered with.
     */
    @Test
    fun migrate11To12AddsKeyLimitColumns() {
        val legacy = helper.createDatabase(dbName, 11)
        legacy.execSQL(
            "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                "publicKeyData, identityId, createdAt) " +
                "VALUES (5, '0', '1', '0', 0, x'02', 'GL2Rq8L3VuBEQfCAZykmUaiXXrsd1Bwub2gcaMmtNbn3', 0)",
        )
        legacy.close()

        val db = helper.runMigrationsAndValidate(dbName, 12, true, DashDatabase.MIGRATION_11_12)
        db.query("SELECT totalBudget, expiresAt FROM public_keys WHERE keyId = 5").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(c.isNull(0))
            assertTrue(c.isNull(1))
        }
        db.execSQL(
            "UPDATE public_keys SET totalBudget = 500000000, expiresAt = 1800000000000 " +
                "WHERE keyId = 5",
        )
        db.query("SELECT totalBudget, expiresAt FROM public_keys WHERE keyId = 5").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(500_000_000L, c.getLong(0))
            assertEquals(1_800_000_000_000L, c.getLong(1))
        }
        db.close()
    }

    /**
     * v12 → v13 adds the nullable `public_keys.contractBoundsKind` column
     * (additive). Pre-existing keys, bounded or not, must survive with a
     * NULL kind (the restore path infers a legacy row's kind), and new rows
     * must accept an explicit kind, including 3 (ContractGroup).
     */
    @Test
    fun migrate12To13AddsContractBoundsKindColumn() {
        helper.createDatabase(dbName, 12).apply {
            execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (x'01', x'02', 1, 'w', 0, 0, 0, 0, 0, 0)",
            )
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "createdAt, lastUpdated, networkRaw, identityIndex, walletId) " +
                    "VALUES (x'0A', 0, 0, 1, 'User', 0, 0, 1, 0, x'01')",
            )
            execSQL(
                "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                    "publicKeyData, contractBoundsData, contractBoundsDocumentTypeName, " +
                    "identityId, createdAt, identityIdData) " +
                    "VALUES (0, '1', '3', '0', 0, x'02AB', x'5B5D', 'contactRequest', " +
                    "'id-base58', 0, x'0A')",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 13, true, DashDatabase.MIGRATION_12_13)

        // Pre-existing rows survive with a NULL kind and their bounds intact.
        db.query(
            "SELECT contractBoundsKind, contractBoundsDocumentTypeName FROM public_keys " +
                "WHERE keyId = 0",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(c.isNull(0))
            assertEquals("contactRequest", c.getString(1))
        }
        // New rows accept an explicit kind.
        db.execSQL(
            "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                "publicKeyData, contractBoundsData, contractBoundsKind, identityId, " +
                "createdAt, identityIdData) " +
                "VALUES (1, '0', '2', '0', 0, x'02CD', x'5B5D', 3, 'id-base58', 0, x'0A')",
        )
        db.query("SELECT contractBoundsKind FROM public_keys WHERE keyId = 1").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(3, c.getInt(0))
        }
        db.close()
    }

    /**
     * v13 → v14 adds the nullable `tokens.oncePerIdentityDistribution`
     * column (additive). Pre-existing token rows must survive with a NULL
     * block, and new rows must accept the JSON `TokenMaterializer` writes.
     */
    @Test
    fun migrate13To14AddsOncePerIdentityDistributionColumn() {
        val tokenColumns = "id, contractId, position, name, baseSupply, decimals, isPaused, " +
            "allowTransferToFrozenBalance, keepsTransferHistory, keepsFreezingHistory, " +
            "keepsMintingHistory, keepsBurningHistory, keepsDirectPricingHistory, " +
            "keepsDirectPurchaseHistory, mintingAllowChoosingDestination, tradeMode, " +
            "createdAt, lastUpdatedAt, canManuallyMint, canManuallyBurn, canFreeze, " +
            "canUnfreeze, canDestroyFrozenFunds, hasEmergencyActions, canChangeMaxSupply, " +
            "canChangeConventions, canChangeTradeMode, hasDistribution"
        helper.createDatabase(dbName, 13).apply {
            // Seed the parent contract so the tokens FK target exists.
            execSQL(
                "INSERT INTO data_contracts (id, name, serializedContract, createdAt, " +
                    "lastAccessedAt, schemaData, documentTypesData, networkRaw, lastUpdated, " +
                    "canBeDeleted, readonly, keepsHistory, documentsKeepHistoryContractDefault, " +
                    "documentsMutableContractDefault, documentsCanBeDeletedContractDefault, " +
                    "hasTokens) " +
                    "VALUES (x'C0', 'c', x'7B7D', 0, 0, x'7B7D', x'5B5D', 1, 0, 0, 0, 0, 0, 1, 1, 1)",
            )
            execSQL(
                "INSERT INTO tokens ($tokenColumns) " +
                    "VALUES (x'C000000000', x'C0', 0, 't', '1000', 8, 0, 1, 1, 1, 1, 1, 1, 1, 1, " +
                    "'NotTradeable', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 14, true, DashDatabase.MIGRATION_13_14)

        // Pre-existing rows survive with a NULL block.
        db.query("SELECT oncePerIdentityDistribution, name FROM tokens WHERE position = 0").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(c.isNull(0))
            assertEquals("t", c.getString(1))
        }
        // New rows accept the materializer's JSON block.
        val block = """{"${'$'}formatVersion":"0","amount":5000}"""
        db.execSQL(
            "INSERT INTO tokens ($tokenColumns, oncePerIdentityDistribution) " +
                "VALUES (x'C000000001', x'C0', 1, 'u', '0', 8, 0, 1, 1, 1, 1, 1, 1, 1, 1, " +
                "'NotTradeable', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, '$block')",
        )
        db.query("SELECT oncePerIdentityDistribution FROM tokens WHERE position = 1").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(block, c.getString(0))
        }
        db.close()
    }

    /**
     * v14 -> v15 adds the DashPay backfill record columns on `wallets`
     * (`dashPayBackfillFloor`, `dashPayBackfillRewoundFrom`,
     * `dashPayBackfillCovered`), all nullable and additive. A pre-migration
     * wallet reads back with no record — native then rewinds once, as it did
     * before the record existed — and a row written afterwards keeps all
     * three, so a restored wallet resumes its backfill instead of restarting
     * it (dashpay/platform#4302).
     */
    @Test
    fun migrate14To15AddsDashPayBackfillColumns() {
        helper.createDatabase(dbName, 14).apply {
            execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (x'01', x'02', 1, 'w', 0, 2309809, 0, 0, 0, 0)",
            )
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "createdAt, lastUpdated, networkRaw, identityIndex, walletId) " +
                    "VALUES (x'0A', 0, 0, 1, 'User', 0, 0, 1, 0, x'01')",
            )
            execSQL(
                "INSERT INTO dashpay_contact_requests (networkRaw, ownerIdentityId, " +
                    "contactIdentityId, isOutgoing, senderKeyIndex, recipientKeyIndex, " +
                    "accountReference, encryptedPublicKey, coreHeightCreatedAt, createdAtMillis, " +
                    "paymentChannelBroken, contactHidden, createdAt, lastUpdated) " +
                    "VALUES (1, x'0A', x'0B', 0, 2, 3, 4, x'05', 1226329, 0, 0, 0, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 15, true, DashDatabase.MIGRATION_14_15)

        db.query(
            "SELECT externalAccountReference FROM dashpay_contact_requests WHERE ownerIdentityId = x'0A'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertTrue("pre-migration contact rows carry no outbound-account marker", c.isNull(0))
        }
        db.execSQL(
            "UPDATE dashpay_contact_requests SET externalAccountReference = 4 WHERE ownerIdentityId = x'0A'",
        )
        db.query(
            "SELECT externalAccountReference FROM dashpay_contact_requests WHERE ownerIdentityId = x'0A'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(4, c.getInt(0))
        }

        db.query(
            "SELECT dashPayBackfillFloor, dashPayBackfillRewoundFrom, dashPayBackfillCovered, " +
                "syncedHeight FROM wallets WHERE walletId = x'01'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertTrue("pre-migration wallets have no backfill record", c.isNull(0))
            assertTrue(c.isNull(1))
            assertTrue(c.isNull(2))
            assertEquals("the cursor itself is untouched", 2_309_809, c.getInt(3))
        }
        db.execSQL(
            "UPDATE wallets SET dashPayBackfillFloor = 2167092, " +
                "dashPayBackfillRewoundFrom = 2537092, dashPayBackfillCovered = x'AABB' " +
                "WHERE walletId = x'01'",
        )
        db.query(
            "SELECT dashPayBackfillFloor, dashPayBackfillRewoundFrom, dashPayBackfillCovered " +
                "FROM wallets WHERE walletId = x'01'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(2_167_092, c.getInt(0))
            assertEquals(2_537_092, c.getInt(1))
            assertTrue(byteArrayOf(0xAA.toByte(), 0xBB.toByte()).contentEquals(c.getBlob(2)))
        }
        db.close()
    }

    /**
     * v15 -> v16 creates the two private contact request scan state tables
     * empty (the first sync reads the store from its start) and leaves the
     * existing rows alone; rows written afterwards keep every column,
     * a full-width position included.
     */
    @Test
    fun migrate15To16AddsPrivateContactScanStateTables() {
        helper.createDatabase(dbName, 15).apply {
            execSQL(
                "INSERT INTO wallets (walletId, walletGroupId, networkRaw, name, birthHeight, " +
                    "syncedHeight, lastSynced, isImported, createdAt, lastUpdated) " +
                    "VALUES (x'01', x'02', 1, 'w', 0, 2309809, 0, 0, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 16, true, DashDatabase.MIGRATION_15_16)

        db.query("SELECT COUNT(*) FROM private_contact_requests_positions").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(0))
        }
        db.query("SELECT syncedHeight FROM wallets WHERE walletId = x'01'").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(2_309_809, c.getInt(0))
        }
        db.execSQL(
            "INSERT INTO private_contact_requests_positions (walletId, identityId, position, " +
                "keyFingerprint) VALUES (x'01', x'0A', -1, x'03')",
        )
        db.execSQL(
            "INSERT INTO private_shielded_addresses (walletId, ownerId, contactId, address) " +
                "VALUES (x'01', x'0A', x'0B', x'09')",
        )
        db.query(
            "SELECT position, keyFingerprint, privatePaymentsUnresolved FROM private_contact_requests_positions",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("the u64 bit pattern survives", -1L, c.getLong(0))
            assertTrue(byteArrayOf(3).contentEquals(c.getBlob(1)))
            assertEquals("the unresolved marker defaults to clear", 0, c.getInt(2))
        }
        db.query("SELECT address FROM private_shielded_addresses WHERE contactId = x'0B'").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(byteArrayOf(9).contentEquals(c.getBlob(0)))
        }
        db.close()
    }

    /**
     * v16 -> v17 (Core to shielded "Max"): the nullable
     * `asset_locks.operationId` column with its unique
     * `(walletId, operationId)` index, and the `wallet_drain_operations`
     * table. A lock stored before the migration keeps every column and has
     * no operation id; afterwards an id is stored once per wallet, and
     * locks without one are not constrained by the index.
     */
    @Test
    fun migrate16To17AddsAssetLockOperationIdsAndWalletDrainOperations() {
        helper.createDatabase(dbName, 16).apply {
            execSQL(
                "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                    "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, createdAt, updatedAt) " +
                    "VALUES ('aa:0', x'01', x'0102', 5, 0, 0, 100000, 1, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 17, true, DashDatabase.MIGRATION_16_17)

        db.query(
            "SELECT amountDuffs, statusRaw, operationId FROM asset_locks WHERE outPointHex = 'aa:0'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(100_000L, c.getLong(0))
            assertEquals(1, c.getInt(1))
            assertTrue("no lock built before the migration belongs to a drain", c.isNull(2))
        }
        db.query("SELECT COUNT(*) FROM wallet_drain_operations").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(0))
        }

        // A second lock without an id: NULLs are distinct in the unique index.
        db.execSQL(
            "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, createdAt, updatedAt) " +
                "VALUES ('bb:0', x'01', x'0102', 5, 0, 0, 1, 0, 0, 0)",
        )
        db.execSQL("UPDATE asset_locks SET operationId = x'0A' WHERE outPointHex = 'aa:0'")
        var refused = false
        try {
            db.execSQL("UPDATE asset_locks SET operationId = x'0A' WHERE outPointHex = 'bb:0'")
        } catch (e: android.database.sqlite.SQLiteConstraintException) {
            refused = true
        }
        assertTrue("one lock per operation id within a wallet", refused)
        // Another wallet may carry the same bytes.
        db.execSQL(
            "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, operationId, createdAt, updatedAt) " +
                "VALUES ('cc:0', x'02', x'0102', 5, 0, 0, 1, 0, x'0A', 0, 0)",
        )

        db.execSQL(
            "INSERT INTO wallet_drain_operations (operationId, walletId, networkRaw, " +
                "fundingAccountIndex, recipientRaw43, createdAtMillis) " +
                "VALUES (x'0A', x'01', 1, 0, x'09', 1700000000000)",
        )
        db.query(
            "SELECT walletId, networkRaw, fundingAccountIndex, recipientRaw43, createdAtMillis " +
                "FROM wallet_drain_operations WHERE operationId = x'0A'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(byteArrayOf(1).contentEquals(c.getBlob(0)))
            assertEquals(1, c.getInt(1))
            assertEquals(0, c.getInt(2))
            assertTrue(byteArrayOf(9).contentEquals(c.getBlob(3)))
            assertEquals(1_700_000_000_000L, c.getLong(4))
        }
        db.close()
    }

    /**
     * v17 -> v18 (masternode voting key check): the three nullable
     * `identities.votingKeyCheck*` columns. A masternode identity stored
     * before the migration keeps its voting key identifier and has nothing
     * recorded, so its key is checked when it is picked to vote.
     */
    @Test
    fun migrate17To18AddsTheVotingKeyCheckColumns() {
        helper.createDatabase(dbName, 17).apply {
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "votingPrivateKeyIdentifier, createdAt, lastUpdated, networkRaw, identityIndex) " +
                    "VALUES (x'04', 0, 0, 1, 'Masternode', 'mnvoting.x', 0, 0, 1, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 18, true, DashDatabase.MIGRATION_17_18)

        db.query(
            "SELECT votingPrivateKeyIdentifier, votingKeyCheckRaw, votingKeyCheckMessage, " +
                "votingKeyCheckAddress, votingKeyCheckRevision FROM identities WHERE identityId = x'04'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("mnvoting.x", c.getString(0))
            assertTrue("nothing is recorded before the migration", c.isNull(1))
            assertTrue(c.isNull(2))
            assertTrue(c.isNull(3))
            assertTrue("no check is counted before the migration", c.isNull(4))
        }
        db.close()
    }

    /**
     * v18 -> v19 (shared masternodes): the nullable
     * `identities.masternodeProTxHash` column. A masternode row stored before
     * the migration keeps its voting key and records no pro_tx_hash, so its
     * votes keep naming its id reversed.
     */
    @Test
    fun migrate18To19AddsTheMasternodeProTxHashColumn() {
        helper.createDatabase(dbName, 18).apply {
            execSQL(
                "INSERT INTO identities (identityId, balance, revision, isLocal, identityType, " +
                    "votingPrivateKeyIdentifier, votingKeyCheckRaw, createdAt, lastUpdated, " +
                    "networkRaw, identityIndex) " +
                    "VALUES (x'04', 0, 0, 1, 'Masternode', 'mnvoting.x', 'valid', 0, 0, 1, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 19, true, DashDatabase.MIGRATION_18_19)

        db.query(
            "SELECT votingPrivateKeyIdentifier, votingKeyCheckRaw, masternodeProTxHash, " +
                "masternodeRoleRaw FROM identities WHERE identityId = x'04'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("mnvoting.x", c.getString(0))
            assertEquals("valid", c.getString(1))
            assertTrue("no pro_tx_hash is recorded before the migration", c.isNull(2))
            assertTrue("no role is recorded before the migration", c.isNull(3))
        }
        db.close()
    }

    /**
     * v19 -> v20 (shielded asset-lock recipients): the nullable
     * `asset_locks.shieldedRecipientRaw43` column. A shielded lock stored
     * before the migration keeps its operation id and records no recipient,
     * so a resume of it names the recipient, as before.
     */
    @Test
    fun migrate19To20AddsTheAssetLockShieldedRecipientColumn() {
        helper.createDatabase(dbName, 19).apply {
            execSQL(
                "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                    "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, operationId, " +
                    "createdAt, updatedAt) " +
                    "VALUES ('aa:0', x'01', x'0102', 5, 0, 0, 100000, 1, x'0A', 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 20, true, DashDatabase.MIGRATION_19_20)

        db.query(
            "SELECT amountDuffs, operationId, shieldedRecipientRaw43 FROM asset_locks " +
                "WHERE outPointHex = 'aa:0'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(100_000L, c.getLong(0))
            assertTrue(byteArrayOf(0x0A).contentEquals(c.getBlob(1)))
            assertTrue("no recipient is recorded before the migration", c.isNull(2))
        }
        db.execSQL(
            "UPDATE asset_locks SET shieldedRecipientRaw43 = x'09' WHERE outPointHex = 'aa:0'",
        )
        db.query("SELECT shieldedRecipientRaw43 FROM asset_locks WHERE outPointHex = 'aa:0'").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(byteArrayOf(9).contentEquals(c.getBlob(0)))
        }
        db.close()
    }

    /**
     * v20 -> v21 (DashPay profile payment addresses): the own and the cached
     * contact profile tables gain three nullable address columns. A profile
     * stored before the migration keeps every column and publishes no
     * address until the next profile sync rewrites it; a recently checked
     * contact profile has its `checkedAtMs` cleared so that sync fetches it.
     */
    @Test
    fun migrate20To21AddsProfilePaymentAddressColumns() {
        helper.createDatabase(dbName, 20).apply {
            execSQL(
                "INSERT INTO identities (identityId, networkRaw, balance, revision, identityIndex, " +
                    "isLocal, identityType, createdAt, lastUpdated) " +
                    "VALUES (x'01', 1, 0, 0, 0, 1, 'user', 0, 0)",
            )
            execSQL(
                "INSERT INTO dashpay_profiles (networkRaw, identityId, displayName, createdAt, lastUpdated) " +
                    "VALUES (1, x'01', 'Alice', 0, 0)",
            )
            execSQL(
                "INSERT INTO dashpay_contact_profiles (networkRaw, ownerIdentityId, contactIdentityId, " +
                    "displayName, checkedAtMs, createdAt, lastUpdated) " +
                    "VALUES (1, x'01', x'02', 'Bob', 1700000000000, 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 21, true, DashDatabase.MIGRATION_20_21)

        for ((table, name) in listOf("dashpay_profiles" to "Alice", "dashpay_contact_profiles" to "Bob")) {
            db.query(
                "SELECT displayName, corePaymentAddress, platformPaymentAddress, shieldedAddress FROM $table",
            ).use { c ->
                assertTrue(c.moveToFirst())
                assertEquals(name, c.getString(0))
                assertTrue("$table: no address before the next sync", c.isNull(1) && c.isNull(2) && c.isNull(3))
            }
        }
        db.query("SELECT checkedAtMs FROM dashpay_contact_profiles").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("the next sync fetches the contact profile again", 0L, c.getLong(0))
        }
        db.execSQL("UPDATE dashpay_contact_profiles SET shieldedAddress = x'0303'")
        db.query("SELECT shieldedAddress FROM dashpay_contact_profiles").use { c ->
            assertTrue(c.moveToFirst())
            assertTrue(byteArrayOf(3, 3).contentEquals(c.getBlob(0)))
        }
        db.close()
    }

    /**
     * v21 -> v22 (per-key repair record): `public_keys` gains
     * `privateKeyLeftUnchecked` and `privateKeyRefused`, both NOT NULL with
     * default 0, and the nullable BLOB `derivationWalletId`. A key stored
     * before the migration keeps every column and carries no record (0, and
     * no derivation wallet), as before the columns existed; a row written
     * after it stores its own record and wallet.
     */
    @Test
    fun migrate21To22AddsThePerKeyRepairRecord() {
        helper.createDatabase(dbName, 21).apply {
            execSQL(
                "INSERT INTO identities (identityId, networkRaw, balance, revision, identityIndex, " +
                    "isLocal, identityType, createdAt, lastUpdated) " +
                    "VALUES (x'0A', 1, 0, 0, 0, 1, 'user', 0, 0)",
            )
            execSQL(
                "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                    "publicKeyData, privateKeyKeychainIdentifier, derivationIdentityIndex, " +
                    "derivationKeyIndex, identityId, createdAt, identityIdData) " +
                    "VALUES (0, '0', '0', '2', 0, x'02AB', NULL, 3, 5, 'id-base58', 0, x'0A')",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 22, true, DashDatabase.MIGRATION_21_22)

        db.query(
            "SELECT privateKeyLeftUnchecked, keyType, derivationIdentityIndex, privateKeyRefused, " +
                "derivationWalletId FROM public_keys WHERE keyId = 0",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("no record for a pre-existing key", 0, c.getInt(0))
            assertEquals("2", c.getString(1))
            assertEquals(3, c.getInt(2))
            assertEquals("no refusal for a pre-existing key", 0, c.getInt(3))
            assertTrue("no derivation wallet for a pre-existing key", c.isNull(4))
        }
        db.execSQL(
            "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                "publicKeyData, privateKeyLeftUnchecked, identityId, createdAt, identityIdData) " +
                "VALUES (1, '0', '0', '4', 0, x'02AB', 1, 'id-base58', 0, x'0A')",
        )
        db.execSQL(
            "INSERT INTO public_keys (keyId, purpose, securityLevel, keyType, readOnly, " +
                "publicKeyData, privateKeyRefused, derivationWalletId, identityId, createdAt, " +
                "identityIdData) VALUES (2, '0', '0', '2', 0, x'02AB', 1, x'0B0B', 'id-base58', 0, x'0A')",
        )
        db.query(
            "SELECT keyId, privateKeyLeftUnchecked, privateKeyRefused, derivationWalletId " +
                "FROM public_keys ORDER BY keyId",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0, c.getInt(1))
            assertEquals(0, c.getInt(2))
            assertTrue(c.moveToNext())
            assertEquals("each row holds its own record", 1, c.getInt(1))
            assertEquals(0, c.getInt(2))
            assertTrue(c.isNull(3))
            assertTrue(c.moveToNext())
            assertEquals(0, c.getInt(1))
            assertEquals("each row holds its own refusal", 1, c.getInt(2))
            assertArrayEquals("each row holds its own derivation wallet", byteArrayOf(0x0B, 0x0B), c.getBlob(3))
        }
        db.close()
    }

    /**
     * v22 -> v23 (identity top-up recipients, dashpay/platform#5924): the
     * nullable `asset_locks.identityRecipientId` column. A lock stored before
     * the migration keeps its operation id and shielded recipient and records
     * no identity recipient: an unbound one must be assigned before it can be
     * resumed. Only a 32-byte blob is stored there, and once stored it does
     * not change.
     */
    @Test
    fun migrate22To23AddsTheAssetLockIdentityRecipientColumn() {
        helper.createDatabase(dbName, 22).apply {
            execSQL(
                "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                    "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, operationId, " +
                    "shieldedRecipientRaw43, createdAt, updatedAt) " +
                    "VALUES ('aa:0', x'01', x'0102', 2, 0, 0, 100000, 1, x'0A', x'0B', 0, 0)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 23, true, DashDatabase.MIGRATION_22_23)

        db.query(
            "SELECT amountDuffs, operationId, shieldedRecipientRaw43, identityRecipientId " +
                "FROM asset_locks WHERE outPointHex = 'aa:0'",
        ).use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(100_000L, c.getLong(0))
            assertTrue(byteArrayOf(0x0A).contentEquals(c.getBlob(1)))
            assertTrue(byteArrayOf(0x0B).contentEquals(c.getBlob(2)))
            assertTrue("no identity recipient is recorded before the migration", c.isNull(3))
        }
        val recipient = "0C".repeat(32)
        val other = "0D".repeat(32)
        // Nothing but a 32-byte blob is stored, so a malformed first
        // recipient can never be frozen by the trigger below.
        for (malformed in listOf("x'0C'", "x'${"0C".repeat(33)}'", "'${recipient}'", "12")) {
            assertThrows(malformed, SQLException::class.java) {
                db.execSQL(
                    "UPDATE asset_locks SET identityRecipientId = $malformed WHERE outPointHex = 'aa:0'",
                )
            }
            assertThrows(malformed, SQLException::class.java) {
                db.execSQL(
                    "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, " +
                        "fundingTypeRaw, identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, " +
                        "createdAt, updatedAt, identityRecipientId) " +
                        "VALUES ('bb:0', x'01', x'0102', 2, 0, 0, 100000, 1, 0, 0, $malformed)",
                )
            }
        }
        db.execSQL("UPDATE asset_locks SET identityRecipientId = x'$recipient' WHERE outPointHex = 'aa:0'")
        db.query("SELECT identityRecipientId FROM asset_locks WHERE outPointHex = 'aa:0'").use { c ->
            assertTrue(c.moveToFirst())
            assertArrayEquals(ByteArray(32) { 0x0C }, c.getBlob(0))
        }
        // Rewriting the same recipient is allowed; changing it is not.
        db.execSQL("UPDATE asset_locks SET identityRecipientId = x'$recipient' WHERE outPointHex = 'aa:0'")
        assertThrows(SQLException::class.java) {
            db.execSQL("UPDATE asset_locks SET identityRecipientId = x'$other' WHERE outPointHex = 'aa:0'")
        }
        assertThrows(SQLException::class.java) {
            db.execSQL("UPDATE asset_locks SET identityRecipientId = NULL WHERE outPointHex = 'aa:0'")
        }
        db.close()
    }

    /**
     * v23 -> v24 (post-quantum Platform addresses, dashpay/platform#7236):
     * the `platform_p2pqkh_addresses` table, created empty. One row per slot
     * of a wallet, and an address hash at one slot of a wallet only.
     */
    @Test
    fun shouldAddThePostQuantumAddressTableMigrating23To24() {
        helper.createDatabase(dbName, 23).close()

        val db = helper.runMigrationsAndValidate(dbName, 24, true, DashDatabase.MIGRATION_23_24)

        db.query("SELECT COUNT(*) FROM platform_p2pqkh_addresses").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0L, c.getLong(0))
        }
        val insert = "INSERT INTO platform_p2pqkh_addresses (walletId, accountIndex, keyClass, " +
            "keyType, addressIndex, addressHash, isUsed, createdAtMillis, lastUpdatedMillis) VALUES "
        db.execSQL(insert + "(x'01', 0, 0, 5, 0, x'0A', 0, 0, 0)")
        // The same hash at another slot of the wallet is refused.
        assertThrows(SQLException::class.java) {
            db.execSQL(insert + "(x'01', 0, 0, 5, 1, x'0A', 0, 0, 0)")
        }
        // Another wallet may hold it.
        db.execSQL(insert + "(x'02', 0, 0, 5, 1, x'0A', 0, 0, 0)")
        db.close()
    }

    /**
     * v24 -> v25 (per-wallet Core accounting, dashpay/platform#7352): the
     * `transaction_accounting` table, created empty, and the
     * `wallets.transactionAccountingBackfilled` marker at 0. The shared row's
     * values are whichever wallet's were stored last, so they are copied to
     * no wallet. Rows go with their wallet and with their transaction.
     */
    @Test
    fun shouldAddPerWalletAccountingMigrating24To25() {
        helper.createDatabase(dbName, 24).apply {
            for (wallet in listOf("x'01'", "x'02'")) {
                execSQL(
                    "INSERT INTO wallets (walletId, walletGroupId, birthHeight, syncedHeight, " +
                        "lastSynced, isImported, createdAt, lastUpdated) " +
                        "VALUES ($wallet, x'', 0, 0, 0, 0, 0, 0)",
                )
            }
            for (txid in listOf("x'0A'", "x'0B'")) {
                execSQL(
                    "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                        "blockTimestamp, blockPosition, hasBlockPosition, direction, transactionType, " +
                        "transactionTypeKind, netAmount, fee, label, firstSeen, createdAt, lastUpdated) " +
                        "VALUES ($txid, x'0102', 2, 7, 0, 0, 0, 1, 'Standard', 0, -110, 10, '', 5, 0, 0)",
                )
            }
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 25, true, DashDatabase.MIGRATION_24_25)

        fun count(sql: String): Long = db.query(sql).use { c ->
            assertTrue(c.moveToFirst())
            c.getLong(0)
        }
        assertEquals(0L, count("SELECT COUNT(*) FROM transaction_accounting"))
        assertEquals(2L, count("SELECT COUNT(*) FROM wallets WHERE transactionAccountingBackfilled = 0"))
        assertEquals(2L, count("SELECT COUNT(*) FROM transactions WHERE netAmount = -110 AND fee = 10"))

        db.execSQL("PRAGMA foreign_keys = ON")
        val insert = "INSERT INTO transaction_accounting (walletId, txid, netAmount, direction, " +
            "fee, lastUpdated) VALUES "
        // One transaction, one row per wallet.
        db.execSQL(insert + "(x'01', x'0A', -110, 1, 10, 0), (x'02', x'0A', 100, 0, NULL, 0)")
        db.execSQL(insert + "(x'02', x'0B', 3, 0, NULL, 0)")
        assertThrows(SQLException::class.java) {
            db.execSQL(insert + "(x'01', x'0A', 5, 0, NULL, 0)")
        }
        db.execSQL("DELETE FROM wallets WHERE walletId = x'01'")
        assertEquals(2L, count("SELECT COUNT(*) FROM transaction_accounting WHERE walletId = x'02'"))
        assertEquals(2L, count("SELECT COUNT(*) FROM transaction_accounting"))
        db.execSQL("DELETE FROM transactions WHERE txid = x'0A'")
        assertEquals(1L, count("SELECT COUNT(*) FROM transaction_accounting"))
        db.close()
    }

    /**
     * v27 -> v28 (recipients of an external Platform-address funding,
     * dashpay/platform#5824): the nullable
     * `asset_locks.platformAddressRecipients` column. A lock stored before
     * the migration keeps everything it had and records none. Only a blob of
     * 1 to 8192 bytes is stored there, and once stored it does not change.
     */
    @Test
    fun shouldAddThePlatformAddressRecipientsColumnMigrating27To28() {
        val identity = "0C".repeat(32)
        helper.createDatabase(dbName, 27).apply {
            execSQL(
                "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, fundingTypeRaw, " +
                    "identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, operationId, " +
                    "shieldedRecipientRaw43, identityRecipientId, createdAt, updatedAt) " +
                    "VALUES ('aa:0', x'01', x'0102', 4, 0, 3, 100000, 1, x'0A', x'0B', x'$identity', 5, 6)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 28, true, DashDatabase.MIGRATION_27_28)

        db.query(
            "SELECT walletId, transactionBytes, fundingTypeRaw, accountIndexRaw, amountDuffs, " +
                "statusRaw, operationId, shieldedRecipientRaw43, identityRecipientId, createdAt, " +
                "updatedAt, platformAddressRecipients FROM asset_locks",
        ).use { c ->
            assertEquals(1, c.count)
            assertTrue(c.moveToFirst())
            assertArrayEquals(byteArrayOf(0x01), c.getBlob(0))
            assertArrayEquals(byteArrayOf(0x01, 0x02), c.getBlob(1))
            assertEquals(listOf(4L, 3L, 100_000L, 1L), (2..5).map(c::getLong))
            assertArrayEquals(byteArrayOf(0x0A), c.getBlob(6))
            assertArrayEquals(byteArrayOf(0x0B), c.getBlob(7))
            assertArrayEquals(ByteArray(32) { 0x0C }, c.getBlob(8))
            assertEquals(listOf(5L, 6L), (9..10).map(c::getLong))
            assertTrue("no recipients are recorded before the migration", c.isNull(11))
        }
        fun update(value: String) = db.execSQL(
            "UPDATE asset_locks SET platformAddressRecipients = $value WHERE outPointHex = 'aa:0'",
        )
        for (malformed in listOf("x''", "zeroblob(8193)", "'text'", "12")) {
            assertThrows(malformed, SQLException::class.java) { update(malformed) }
            assertThrows(malformed, SQLException::class.java) {
                db.execSQL(
                    "INSERT INTO asset_locks (outPointHex, walletId, transactionBytes, " +
                        "fundingTypeRaw, identityIndexRaw, accountIndexRaw, amountDuffs, statusRaw, " +
                        "createdAt, updatedAt, platformAddressRecipients) " +
                        "VALUES ('bb:0', x'01', x'0102', 4, 0, 0, 100000, 1, 0, 0, $malformed)",
                )
            }
        }
        update("x'010002'")
        // The same record again is allowed; changing or clearing it is not.
        update("x'010002'")
        assertThrows(SQLException::class.java) { update("x'010003'") }
        assertThrows(SQLException::class.java) { update("NULL") }
        db.query("SELECT platformAddressRecipients FROM asset_locks").use { c ->
            assertTrue(c.moveToFirst())
            assertArrayEquals(byteArrayOf(1, 0, 2), c.getBlob(0))
        }
        db.close()
    }

    /**
     * v28 -> v29 adds the `tracked_masternodes` table, empty: a store that
     * held wallets keeps them, and the new table takes one row per network
     * and proTxHash.
     */
    @Test
    fun shouldAddTheTrackedMasternodesTableMigrating28To29() {
        helper.createDatabase(dbName, 28).apply {
            execSQL(
                "INSERT INTO wallet_manager_metadata (networkRaw, combinedSyncHeight, walletCount, " +
                    "createdAt, lastUpdated) VALUES (1, 7, 2, 5, 6)",
            )
            close()
        }

        val db = helper.runMigrationsAndValidate(dbName, 29, true, DashDatabase.MIGRATION_28_29)

        db.query("SELECT combinedSyncHeight, walletCount FROM wallet_manager_metadata").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(listOf(7L, 2L), (0..1).map(c::getLong))
        }
        db.query("SELECT COUNT(*) FROM tracked_masternodes").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals("no masternode is tracked before the migration", 0L, c.getLong(0))
        }
        val hash = "0A".repeat(32)
        fun insert(network: Int) = db.execSQL(
            "INSERT INTO tracked_masternodes (networkRaw, proTxHash, label, addedAt, snapshotJson) " +
                "VALUES ($network, x'$hash', NULL, 100, '{}')",
        )
        insert(1)
        // The same masternode hash on another network is another row; twice on one network is not.
        insert(0)
        assertThrows(SQLException::class.java) { insert(1) }
        db.close()
    }

    /**
     * v29 -> v30 (pending operations, dashpay/platform#6308): the
     * `pending_operations` and `pending_operation_gates` tables, created
     * empty. A row's gates go with it, and an operation id is stored once.
     */
    @Test
    fun shouldAddThePendingOperationTablesMigrating29To30() {
        helper.createDatabase(dbName, 29).close()

        val db = helper.runMigrationsAndValidate(dbName, 30, true, DashDatabase.MIGRATION_29_30)
        db.execSQL("PRAGMA foreign_keys = ON")

        for (table in listOf("pending_operations", "pending_operation_gates")) {
            db.query("SELECT COUNT(*) FROM $table").use { c ->
                assertTrue(c.moveToFirst())
                assertEquals(0L, c.getLong(0))
            }
        }
        val insert = "INSERT INTO pending_operations (operationId, networkRaw, walletId, intentKey, " +
            "isOpen, createdAt, closedAt, body) VALUES "
        db.execSQL(insert + "(x'01', 1, x'AA', 'intent', 1, 10, NULL, x'B0')")
        // The same operation id is refused.
        assertThrows(SQLException::class.java) {
            db.execSQL(insert + "(x'01', 1, x'AA', 'other', 1, 11, NULL, x'B1')")
        }
        db.execSQL("INSERT INTO pending_operation_gates (operationId, `key`) VALUES (x'01', x'C0')")
        // A gate of an operation that is not stored is refused.
        assertThrows(SQLException::class.java) {
            db.execSQL("INSERT INTO pending_operation_gates (operationId, `key`) VALUES (x'02', x'C1')")
        }
        db.execSQL("DELETE FROM pending_operations WHERE operationId = x'01'")
        db.query("SELECT COUNT(*) FROM pending_operation_gates").use { c ->
            assertTrue(c.moveToFirst())
            assertEquals(0L, c.getLong(0))
        }
        db.close()
    }

    /** The requested contiguous path from the pre-u64 v4 schema to latest. */
    @Test
    fun migrate4ToLatest() {
        helper.createDatabase(dbName, 4).close()
        helper.runMigrationsAndValidate(
            dbName,
            30,
            true,
            DashDatabase.MIGRATION_4_5,
            DashDatabase.MIGRATION_5_6,
            DashDatabase.MIGRATION_6_7,
            DashDatabase.MIGRATION_7_8,
            DashDatabase.MIGRATION_8_9,
            DashDatabase.MIGRATION_9_10,
            DashDatabase.MIGRATION_10_11,
            DashDatabase.MIGRATION_11_12,
            DashDatabase.MIGRATION_12_13,
            DashDatabase.MIGRATION_13_14,
            DashDatabase.MIGRATION_14_15,
            DashDatabase.MIGRATION_15_16,
            DashDatabase.MIGRATION_16_17,
            DashDatabase.MIGRATION_17_18,
            DashDatabase.MIGRATION_18_19,
            DashDatabase.MIGRATION_19_20,
            DashDatabase.MIGRATION_20_21,
            DashDatabase.MIGRATION_21_22,
            DashDatabase.MIGRATION_22_23,
            DashDatabase.MIGRATION_23_24,
            DashDatabase.MIGRATION_24_25,
            DashDatabase.MIGRATION_25_26,
            DashDatabase.MIGRATION_26_27,
            DashDatabase.MIGRATION_27_28,
            DashDatabase.MIGRATION_28_29,
            DashDatabase.MIGRATION_29_30,
        ).close()
    }

    /** The full chain from v1 must also land on a valid v30 schema. */
    @Test
    fun migrateAllTheWayFrom1() {
        helper.createDatabase(dbName, 1).close()
        helper.runMigrationsAndValidate(
            dbName,
            30,
            true,
            DashDatabase.MIGRATION_1_2,
            DashDatabase.MIGRATION_2_3,
            DashDatabase.MIGRATION_3_4,
            DashDatabase.MIGRATION_4_5,
            DashDatabase.MIGRATION_5_6,
            DashDatabase.MIGRATION_6_7,
            DashDatabase.MIGRATION_7_8,
            DashDatabase.MIGRATION_8_9,
            DashDatabase.MIGRATION_9_10,
            DashDatabase.MIGRATION_10_11,
            DashDatabase.MIGRATION_11_12,
            DashDatabase.MIGRATION_12_13,
            DashDatabase.MIGRATION_13_14,
            DashDatabase.MIGRATION_14_15,
            DashDatabase.MIGRATION_15_16,
            DashDatabase.MIGRATION_16_17,
            DashDatabase.MIGRATION_17_18,
            DashDatabase.MIGRATION_18_19,
            DashDatabase.MIGRATION_19_20,
            DashDatabase.MIGRATION_20_21,
            DashDatabase.MIGRATION_21_22,
            DashDatabase.MIGRATION_22_23,
            DashDatabase.MIGRATION_23_24,
            DashDatabase.MIGRATION_24_25,
            DashDatabase.MIGRATION_25_26,
            DashDatabase.MIGRATION_26_27,
            DashDatabase.MIGRATION_27_28,
            DashDatabase.MIGRATION_28_29,
            DashDatabase.MIGRATION_29_30,
        ).close()
    }
}
