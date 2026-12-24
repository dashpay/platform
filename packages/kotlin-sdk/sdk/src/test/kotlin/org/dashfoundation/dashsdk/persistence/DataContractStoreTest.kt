package org.dashfoundation.dashsdk.persistence

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenHistoryEventEntity
import org.dashfoundation.dashsdk.persistence.tokens.TokenMaterializer
import org.dashfoundation.dashsdk.queries.ContractWithSerialization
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
 * The rows `Sdk.saveDataContract` and `DashDatabase.storeDataContract` write,
 * with the plan Rust would return given by hand: the JVM tests load no native
 * library. `contract_save/tests.rs` covers which plan it is.
 */
@RunWith(RobolectricTestRunner::class)
class DataContractStoreTest {

    private lateinit var db: DashDatabase
    private val contractId = ByteArray(32) { 7 }
    private val ownerId = ByteArray(32) { 9 }
    private val tokenRow = TokenMaterializer.tokenId(contractId, 0)
    private val registered = mutableListOf<ByteArray>()

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
    }

    @After
    fun tearDown() {
        db.close()
    }

    /** A contract with one token, "coin", as the contract fetch returns it. */
    private fun contract(
        version: Int,
        maxSupply: String = "null",
        keywords: String = "[]",
        startAsPaused: Boolean = false,
    ) = ContractWithSerialization(
        json = """{"${'$'}formatVersion":"1","id":"${base58Encode(contractId)}","ownerId":"${base58Encode(ownerId)}",
            "version":$version,"config":{"${'$'}formatVersion":"1","canBeDeleted":true,"documentsMutableContractDefault":false},
            "documentSchemas":{},"groups":{},"keywords":$keywords,"description":"About v$version",
            "tokens":{"0":{"${'$'}formatVersion":"0","baseSupply":1000,"maxSupply":$maxSupply,
            "startAsPaused":$startAsPaused,"conventions":{"${'$'}formatVersion":"0","decimals":2,
            "localizations":{"en":{"singularForm":"coin","pluralForm":"coins"}}}}}}""",
        binarySerialization = byteArrayOf(version.toByte()),
    )

    private suspend fun save(
        change: DataContractSaveChange,
        fetched: ContractWithSerialization,
        name: String? = null,
    ) = db.storeDataContract(
        contractId, fetched, Network.TESTNET, name,
        plan = { ContractSavePlan(change, "coin Token Contract") },
        // The SDK registers on another dispatcher, from inside the transaction.
        register = { withContext(Dispatchers.IO) { registered += it } },
    )

    private suspend fun tokens() = db.tokenDao().getTokensByNetwork(Network.TESTNET.ffiValue)

    private suspend fun keywords() =
        db.documentDao().observeKeywordsByContract(base58Encode(contractId)).first().map { it.keyword }.sorted()

    @Test
    fun should_store_a_contract_with_its_tokens() = runTest {
        val saved = save(DataContractSaveChange.ADDED, contract(1, keywords = """["alpha","beta"]"""))

        assertEquals("coin Token Contract", saved.contract.name)
        val row = db.dataContractDao().getById(contractId)!!
        assertEquals(1, row.version)
        assertArrayEquals(ownerId, row.ownerId)
        assertEquals("About v1", row.contractDescription)
        assertTrue(row.hasTokens)
        assertTrue(row.canBeDeleted)
        assertFalse(row.documentsMutableContractDefault)
        assertNull(row.ownerIdentityId)
        assertEquals(listOf("alpha", "beta"), keywords())
        assertArrayEquals(byteArrayOf(1), registered.single())

        val token = tokens().single()
        assertArrayEquals(tokenRow, token.id)
        assertEquals("coin", token.name)
        assertEquals("1000", token.baseSupply)
        assertNull(token.maxSupply)
        assertEquals(emptyList<Any>(), db.tokenDao().getTokensByNetwork(Network.MAINNET.ffiValue))
    }

    @Test
    fun should_store_a_new_contract_under_the_name_given() = runTest {
        assertEquals("Mine", save(DataContractSaveChange.ADDED, contract(1), name = " Mine ").contract.name)
        db.dataContractDao().deleteById(contractId)
        val blank = save(DataContractSaveChange.ADDED, contract(1), name = "  ")
        assertEquals("coin Token Contract", blank.contract.name)
    }

    @Test
    fun should_keep_what_the_user_has_when_a_contract_is_saved_again() = runTest {
        save(DataContractSaveChange.ADDED, contract(1, keywords = """["alpha"]"""), name = "Mine")
        val firstContract = db.dataContractDao().getById(contractId)!!
        val firstToken = tokens().single()
        db.tokenDao().updatePaused(tokenRow, true)
        db.tokenDao().insertBalance(
            TokenBalanceEntity(
                tokenId = "id", identityId = ownerId, balance = UInt64Value(5uL),
                networkRaw = Network.TESTNET.ffiValue, tokenRef = tokenRow,
            ),
        )
        db.tokenDao().upsertHistoryEvent(
            TokenHistoryEventEntity(
                id = "event", eventType = "Mint", performedByIdentity = ownerId, tokenRef = tokenRow,
            ),
        )
        db.identityDao().upsert(IdentityEntity(identityId = ownerId, networkRaw = Network.TESTNET.ffiValue))

        save(DataContractSaveChange.UNCHANGED, contract(1, keywords = """["alpha"]"""))
        val saved = save(
            DataContractSaveChange.UPDATED,
            contract(2, maxSupply = "0", keywords = """["beta"]"""),
            name = "Other",
        )

        assertEquals("Mine", saved.contract.name)
        assertEquals(firstContract.createdAt, saved.contract.createdAt)
        assertEquals(2, db.dataContractDao().getById(contractId)!!.version)
        assertArrayEquals(ownerId, saved.contract.ownerIdentityId)
        assertEquals(listOf("beta"), keywords())
        val token = tokens().single()
        assertTrue(token.isPaused)
        assertEquals(firstToken.createdAt, token.createdAt)
        // An explicit cap of zero is a cap, not "unlimited".
        assertEquals("0", token.maxSupply)
        assertEquals(5uL, db.tokenDao().getBalance("id", ownerId)!!.balance.value)
        assertEquals(1, db.tokenDao().observeHistoryByToken(tokenRow).first().size)
    }

    @Test
    fun should_keep_a_stored_version_newer_than_the_fetched_one() = runTest {
        save(DataContractSaveChange.ADDED, contract(3, maxSupply = "7"))
        registered.clear()
        // As an older build left it: the contract without its token rows.
        db.tokenDao().deleteAllTokens()

        val saved = save(DataContractSaveChange.KEPT_NEWER, contract(2))

        assertEquals(3, saved.contract.version)
        assertEquals("7", tokens().single().maxSupply)
        // The kept version reaches the SDK's context, the older one does not.
        assertArrayEquals(byteArrayOf(3), registered.single())
    }

    @Test
    fun should_write_nothing_when_the_contract_is_refused_or_not_registered() = runTest {
        assertThrows(DashSdkError.InvalidParameter::class.java) {
            runBlocking {
                db.storeDataContract(
                    contractId, contract(1), Network.TESTNET, null,
                    plan = { throw DashSdkError.InvalidParameter("refused") },
                    register = { registered += it },
                )
            }
        }
        assertEquals(0, registered.size)
        assertThrows(DashSdkError.InternalError::class.java) {
            runBlocking {
                db.storeDataContract(
                    contractId, contract(1), Network.TESTNET, null,
                    plan = { ContractSavePlan(DataContractSaveChange.ADDED, "n") },
                    register = { throw DashSdkError.InternalError("no") },
                )
            }
        }
        assertNull(db.dataContractDao().getById(contractId))
        assertEquals(0, tokens().size)
    }

    @Test
    fun should_decode_the_plan_rust_writes() {
        for (change in DataContractSaveChange.entries) {
            assertEquals(
                ContractSavePlan(change, "Coin Token Contract"),
                ContractSavePlan.fromJson(
                    """{"change":"${change.wireName}","version":3,"defaultName":"Coin Token Contract"}""",
                ),
            )
        }
        assertThrows(DashSdkError.InternalError::class.java) {
            ContractSavePlan.fromJson("""{"change":"other","version":3,"defaultName":"n"}""")
        }
    }
}
