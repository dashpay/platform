package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import java.util.Base64
import java.util.Date
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.security.PlaintextIdentityKeysKeystore
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.wallet.deleteIdentityFromDevice
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * [fetchedIdentityPublicKeys], [mergeFetchedPublicKeys] and [contractBounds]: the keys of an
 * identity no wallet holds. Ports the cases of Swift's `FetchedIdentityPublicKeysTests`.
 */
@RunWith(RobolectricTestRunner::class)
class FetchedIdentityPublicKeysTest {
    private val testnet = Network.TESTNET.ffiValue
    private val identityId = ByteArray(32) { 0x35 }
    private val boundId = ByteArray(32) { 0x6B }
    private val walletId = ByteArray(32) { 7 }
    private lateinit var db: DashDatabase

    @Before
    fun setUp() = runBlocking {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        db.identityDao().upsert(IdentityEntity(identityId = identityId, networkRaw = testnet))
    }

    @After
    fun tearDown() = db.close()

    private fun data(seed: Int) = ByteArray(33) { seed.toByte() }

    /** One key as rs-dpp writes it (`identity_public_key` `json_round_trip_with_full_wire_shape`). */
    private fun key(
        id: String = "0",
        type: String = "0",
        purpose: String = "0",
        bounds: String = """"contractBounds":null,""",
        data: ByteArray = data(id.toIntOrNull() ?: 0),
        extra: String = "",
    ) = """{"${'$'}formatVersion":"1","id":$id,"purpose":$purpose,"securityLevel":2,$bounds"type":$type,""" +
        """"readOnly":false,"data":"${Base64.getEncoder().encodeToString(data)}"$extra}"""

    private fun bounds(type: String, extra: String = "", id: String = boundId.toBase58String()) =
        """"contractBounds":{"${'$'}type":"$type","id":"$id"$extra},"""

    private fun read(vararg keys: String) =
        fetchedIdentityPublicKeys("""{"id":"x","publicKeys":[${keys.joinToString()}],"balance":1}""", identityId)

    private suspend fun merge(vararg keys: String) = db.mergeFetchedPublicKeys(identityId, testnet, read(*keys))

    private suspend fun rows() = db.publicKeyDao().getByIdentityId(identityId.toBase58String())

    // ── Reading ──────────────────────────────────────────────────────────

    @Test
    fun `should read every field of a key`() {
        val row = read(
            key(
                id = "4294967295", type = "11", purpose = "3", data = data(9),
                extra = ""","disabledAt":1700000000000,"totalBudget":"18446744073709551615","expiresAt":5""",
            ),
        ).single()

        assertEquals(listOf(-1, "3", "2", "11"), listOf(row.keyId, row.purpose, row.securityLevel, row.keyType))
        assertEquals(listOf(1_700_000_000_000L, -1L, 5L), listOf(row.disabledAt, row.totalBudget, row.expiresAt))
        assertArrayEquals(data(9), row.publicKeyData)
        assertFalse(row.readOnly)
        assertEquals(identityId.toBase58String(), row.identityId)
        assertArrayEquals(identityId, row.identityIdData)
        assertEquals(0, row.contractBoundsKind)
        assertNull(row.contractBounds)
    }

    @Test
    fun `should read the three kinds of bounds`() {
        val rows = read(
            key("1", bounds = bounds("singleContract")),
            key("2", bounds = bounds("documentType", ""","documentTypeName":"note"""")),
            key("3", bounds = bounds("contractGroup")),
        )

        assertEquals(listOf(1, 2, 3), rows.map { it.contractBoundsKind })
        assertEquals(
            listOf(
                ContractBounds.SingleContract(boundId),
                ContractBounds.SingleContractDocumentType(boundId, "note"),
                ContractBounds.ContractGroup(boundId),
            ),
            rows.map { it.contractBounds },
        )
    }

    @Test
    fun `should read an empty list as complete`() = assertEquals(emptyList<PublicKeyEntity>(), read())

    @Test
    fun `should refuse the whole list when one key does not read`() {
        for ((bad, reason) in listOf(
            key("5", type = "99") to "key 5 has the unknown type 99",
            key("5", purpose = "99") to "key 5 has the unknown purpose 99",
            key("5", type = "\"0\"") to "key 5 has no readable type",
            key("4294967296") to "a key has no readable id",
            key("5", bounds = "") to "key 5 has no readable bounds",
            key("5", bounds = bounds("everything")) to "key 5 has bounds of the unknown kind everything",
            key("5", bounds = bounds("documentType")) to "key 5 has no readable bounds",
            key("5", bounds = bounds("singleContract", id = "abc")) to "key 5 has no readable bounds",
            key("5", extra = ""","expiresAt":-1""") to "key 5 has no readable expiresAt",
            key("5").replace("\"data\":\"", "\"data\":\"*") to "key 5 has no readable data",
            key("5").replace("false", "0") to "key 5 has no readable readOnly flag",
            key("1") to "key 1 is listed twice",
            "7" to "an entry is not a key",
        )) {
            val refused = assertThrows(reason, DashSdkError.SerializationError::class.java) { read(key("1"), bad) }
            assertEquals(
                "This identity's keys could not be read, so nothing was stored: $reason.",
                refused.message,
            )
        }
        for (json in listOf("""{"balance":1}""", """{"publicKeys":null}""", "[]", "not json")) {
            assertThrows(DashSdkError.SerializationError::class.java) { fetchedIdentityPublicKeys(json, identityId) }
        }
    }

    // ── Merging ──────────────────────────────────────────────────────────

    @Test
    fun `should update a stored key and keep what this device knows of it`() = runBlocking {
        merge(key("0"), key("1"))
        val stored = rows()[1].copy(
            privateKeyKeychainIdentifier = "privkey.ab",
            privateKeyRefused = true,
            derivationIdentityIndex = 3,
            derivationKeyIndex = 5,
            derivationWalletId = walletId,
            createdAt = Date(1),
            lastAccessed = Date(2),
        )
        db.publicKeyDao().update(stored)

        merge(
            key("0"),
            key("1", bounds = bounds("contractGroup"), extra = ""","disabledAt":8,"totalBudget":9,"expiresAt":10"""),
            key("2"),
        )

        assertEquals(listOf(0, 1, 2), rows().map { it.keyId })
        val updated = rows()[1]
        assertEquals(listOf(8L, 9L, 10L), listOf(updated.disabledAt, updated.totalBudget, updated.expiresAt))
        assertEquals(ContractBounds.ContractGroup(boundId), updated.contractBounds)
        assertEquals(stored.id, updated.id)
        assertEquals("privkey.ab", updated.privateKeyKeychainIdentifier)
        assertTrue(updated.privateKeyRefused)
        assertEquals(3 to 5, updated.derivationIdentityIndex to updated.derivationKeyIndex)
        assertArrayEquals(walletId, updated.derivationWalletId)
        assertEquals(Date(1) to Date(2), updated.createdAt to updated.lastAccessed)
    }

    /** Platform never removes a key, so such an answer is from before the key was added. */
    @Test
    fun `should keep a stored key the answer does not list`() = runBlocking {
        merge(key("0"), key("1"))
        merge(key("0"))
        assertEquals(listOf(0, 1), rows().map { it.keyId })
    }

    @Test
    fun `should replace a stored key that is another key under the same id`() = runBlocking {
        merge(key("1"))
        db.publicKeyDao().update(rows().single().copy(privateKeyKeychainIdentifier = "privkey.ab"))

        merge(key("1", data = data(0x7F)))

        val row = rows().single()
        assertArrayEquals(data(0x7F), row.publicKeyData)
        assertNull(row.privateKeyKeychainIdentifier)
    }

    @Test
    fun `should write nothing for a wallet's identity or one of another network`() = runBlocking {
        db.mergeFetchedPublicKeys(identityId, Network.MAINNET.ffiValue, read(key("0")))
        assertTrue(rows().isEmpty())

        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = testnet))
        db.identityDao().upsert(IdentityEntity(identityId = identityId, networkRaw = testnet, walletId = walletId))
        merge(key("0"))
        assertTrue(rows().isEmpty())
    }

    /** Loaded first, found by a wallet later: the wallet's persister takes over the same rows. */
    @Test
    fun `should hand a loaded key with its private key to the wallet that finds the identity`() = runBlocking {
        merge(key("0"))
        val loaded = rows().single().copy(privateKeyKeychainIdentifier = "privkey.ab")
        db.publicKeyDao().update(loaded)
        db.walletDao().upsert(WalletEntity(walletId = walletId, networkRaw = testnet))
        db.identityDao().upsert(IdentityEntity(identityId = identityId, networkRaw = testnet, walletId = walletId))
        val handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 2, 0, false, true, 8,
            data(0), ByteArray(20), true, walletId,
            false, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = rows().single()
        assertEquals(loaded.id, row.id)
        assertEquals("privkey.ab", row.privateKeyKeychainIdentifier)
        assertEquals(8L, row.disabledAt)
    }

    @Test
    fun `should remove a loaded identity with its keys and its added private key`() = runBlocking {
        val storage = WalletStorage(ApplicationProvider.getApplicationContext(), PlaintextIdentityKeysKeystore())
        storage.deleteAll()
        merge(key("0"), key("1"))
        storage.storePrivateKey(data(1).toHex(), ByteArray(32) { 1 })

        val handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        val result = deleteIdentityFromDevice(identityId, Network.TESTNET, handler, db, storage, { false })

        assertEquals(emptyList<String>(), result.keysLeft)
        assertTrue(rows().isEmpty())
        assertFalse(storage.hasPrivateKey(data(1).toHex()))
    }

    // ── Bounds of a stored key ───────────────────────────────────────────

    @Test
    fun `should infer the bounds of a key stored before their kind was recorded`() {
        val row = read(key("2", bounds = bounds("documentType", ""","documentTypeName":"note""""))).single()
        assertEquals(
            ContractBounds.SingleContractDocumentType(boundId, "note"),
            row.copy(contractBoundsKind = null).contractBounds,
        )
        assertEquals(
            ContractBounds.SingleContract(boundId),
            row.copy(contractBoundsKind = null, contractBoundsDocumentTypeName = null).contractBounds,
        )
        assertNull("a kind this build does not know", row.copy(contractBoundsKind = 4).contractBounds)
        assertNull("an id that does not read", row.copy(contractBoundsData = ByteArray(3)).contractBounds)
    }
}
