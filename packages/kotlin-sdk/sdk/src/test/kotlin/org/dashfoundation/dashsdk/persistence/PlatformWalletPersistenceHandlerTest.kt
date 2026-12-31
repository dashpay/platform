package org.dashfoundation.dashsdk.persistence

import android.content.Context
import android.database.Cursor
import android.database.sqlite.SQLiteException
import android.os.CancellationSignal
import androidx.room.Room
import androidx.sqlite.db.SupportSQLiteDatabase
import androidx.sqlite.db.SupportSQLiteOpenHelper
import androidx.sqlite.db.SupportSQLiteQuery
import androidx.sqlite.db.SupportSQLiteStatement
import androidx.sqlite.db.framework.FrameworkSQLiteOpenHelperFactory
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.wallet.PlatformWalletPersistenceCapabilities
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PendingInputEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.PlatformAddressesSyncStateEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.security.PendingIdentityKeyDelete
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Robolectric round-trip tests over [PlatformWalletPersistenceHandler] +
 * in-memory [DashDatabase].
 *
 * Validates the transactional bracketing contract (begin → buffered
 * writes → end(false) discards / end(true) commits) and the per-callback
 * field mapping against the Room DAOs, mirroring
 * `PlatformWalletPersistenceHandler.swift` semantics.
 *
 * The handler is constructed with `Dispatchers.Unconfined` so its
 * `runBlocking` bodies execute inline on the test thread (the production
 * default is a dedicated single-thread executor).
 */
@RunWith(RobolectricTestRunner::class)
class PlatformWalletPersistenceHandlerTest {

    private lateinit var db: DashDatabase
    private lateinit var handler: PlatformWalletPersistenceHandler

    private val walletId = ByteArray(32) { 1 }
    private val groupId = ByteArray(32) { 2 }
    private val testnet = 1

    /**
     * What the sweep pass "decodes" from a stored record's bytes, keyed by
     * txid. Every fixture records transactions with dummy bytes
     * (`ByteArray(10) { 5 }`) that the native decoder could never decode, and
     * the native decoder is not loadable under Robolectric anyway, so
     * [recordTransaction] registers each record's `inputOutpoints` here and
     * [storedInputs] hands them back. A txid never registered throws, as
     * the production decoder would on bytes it cannot parse — a fixture
     * that seeds a loser row directly must register its inputs.
     */
    private val recordedInputs = HashMap<String, List<ByteArray>>()

    private val storedInputs = StoredTransactionInputs { txid, _ ->
        recordedInputs[txid.toHex()]
            ?: error("test decoder: no inputs registered for ${txid.toHex()}")
    }

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        handler = newHandler()
    }

    @After
    fun tearDown() {
        db.close()
    }

    /** A handler over [db] wired to the test decoder — also the suite's "restart" idiom. */
    private fun newHandler(deriver: PrivateKeyDeriver? = null): PlatformWalletPersistenceHandler =
        PlatformWalletPersistenceHandler(
            db,
            Dispatchers.Unconfined,
            deriver,
            storedTransactionInputs = storedInputs,
            storeRules = GoldenStoreRules,
        )

    /**
     * `onWalletChangesetTransaction` through the test decoder: registers
     * the record's [inputOutpointCount] input outpoints under [txid] so a
     * later sweep of it can key its hold by outpoint, then forwards the
     * call unchanged.
     */
    private fun recordTransaction(
        h: PlatformWalletPersistenceHandler,
        walletId: ByteArray,
        txid: ByteArray,
        txData: ByteArray,
        context: Int,
        blockHeight: Int,
        blockHash: ByteArray,
        blockTimestamp: Int,
        direction: Int,
        transactionType: String,
        transactionTypeKind: Int,
        netAmount: Long,
        fee: Long,
        hasFee: Boolean,
        label: String,
        firstSeen: Long,
        inputOutpoints: ByteArray,
        inputOutpointCount: Int,
        accountTypeTag: Byte = (-1).toByte(),
        accountStandardTag: Byte = 0,
        accountIndex: Int = -1,
        accountRegistrationIndex: Int = 0,
        accountKeyClass: Int = 0,
        accountUserIdentityId: ByteArray = ByteArray(0),
        accountFriendIdentityId: ByteArray = ByteArray(0),
        blockPosition: Int = 0,
        hasBlockPosition: Boolean = false,
    ): Int {
        registerInputs(txid, List(inputOutpointCount) { i -> inputOutpoints.copyOfRange(i * 36, i * 36 + 36) })
        return h.onWalletChangesetTransaction(
            walletId, txid, txData, context, blockHeight, blockHash, blockTimestamp, direction,
            transactionType, transactionTypeKind, netAmount, fee, hasFee, label, firstSeen,
            inputOutpoints, inputOutpointCount, accountTypeTag, accountStandardTag, accountIndex,
            accountRegistrationIndex, accountKeyClass, accountUserIdentityId,
            accountFriendIdentityId, blockPosition, hasBlockPosition,
        )
    }

    /** Register what the test decoder returns for [txid] (for rows seeded directly). */
    private fun registerInputs(txid: ByteArray, inputs: List<ByteArray>) {
        recordedInputs[txid.toHex()] = inputs
    }

    /**
     * The sweep slot as the JNI trampoline packs it: [losers] as one flat
     * 32·N array plus count, [released] as one flat 36·M array plus count,
     * and the winner's mined height as the `(has, height)` pair — -1 here
     * means an IS-locked, unmined winner (`has = false`).
     */
    private fun sweep(
        h: PlatformWalletPersistenceHandler,
        wallet: ByteArray,
        losers: List<ByteArray>,
        winner: ByteArray,
        released: List<ByteArray>,
        winnerMinedHeight: Int,
    ): Int = h.onWalletChangesetTransactionsSwept(
        wallet,
        losers.fold(ByteArray(0)) { acc, txid -> acc + txid },
        losers.size,
        winner,
        released.fold(ByteArray(0)) { acc, outpoint -> acc + outpoint },
        released.size,
        winnerMinedHeight >= 0,
        if (winnerMinedHeight >= 0) winnerMinedHeight else 0,
    )

    /** One committed round carrying a single sweep batch. */
    private fun sweepRound(
        wallet: ByteArray,
        losers: List<ByteArray>,
        winner: ByteArray,
        released: List<ByteArray> = emptyList(),
        winnerMinedHeight: Int = 400,
        h: PlatformWalletPersistenceHandler = handler,
    ) {
        h.onChangesetBegin(wallet)
        assertEquals(0, sweep(h, wallet, losers, winner, released, winnerMinedHeight))
        assertEquals(0, h.onChangesetEnd(wallet, success = true))
    }

    /**
     * The wallet + BIP44 account + one `CoreAddressEntity` prologue every
     * restore-facing fixture needs: a TXO on [address] routes to the
     * account through `core_addresses` (Android txos carry no accountId
     * FK), which is what `onLoadWalletList` needs to hand it back.
     */
    private suspend fun seedWalletWithAddress(
        wallet: ByteArray,
        address: String,
        xpubFill: Byte = 30,
    ) {
        handler.onPersistWalletMetadata(wallet, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            wallet, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { xpubFill },
        )
        val account = db.accountDao().observeByWallet(wallet).first().single()
        saveCoreAddress(account.id, address, wallet)
    }

    /** Save the BIP44 `core_addresses` row for [address] under [accountId]
     *  (null: a row with no account), as a real wallet load leaves it. */
    private suspend fun saveCoreAddress(accountId: Long?, address: String, wallet: ByteArray = walletId) {
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = wallet,
                address = address,
                poolTypeTag = 0,
                addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/0",
                accountId = accountId,
            ),
        )
    }

    /** The constructor is public API: an app compiled against an older SDK links it by this descriptor. */
    @Test
    fun shouldKeepThePublicConstructorsDescriptor() {
        val parameters = listOf(
            "org.dashfoundation.dashsdk.persistence.DashDatabase",
            "kotlinx.coroutines.CoroutineDispatcher",
            "org.dashfoundation.dashsdk.persistence.PrivateKeyDeriver",
            "org.dashfoundation.dashsdk.Network",
            "org.dashfoundation.dashsdk.persistence.StoredTransactionInputs",
            "kotlin.jvm.functions.Function3",
            "kotlin.jvm.functions.Function2",
            "org.dashfoundation.dashsdk.persistence.CanonicalTokenIds",
            "boolean",
        )
        val declared = PlatformWalletPersistenceHandler::class.java.constructors
            .map { constructor -> constructor.parameterTypes.map { it.name } }
        assertTrue(declared.contains(parameters))
        assertTrue(
            "the one behind the defaults",
            declared.contains(parameters + listOf("int", "kotlin.jvm.internal.DefaultConstructorMarker")),
        )
    }

    @Test
    fun persistenceCapabilitiesAreExplicitAndFailClosedByDefault() {
        val noOpBridge = object : NativePersistenceBridge() {}
        assertEquals(0, noOpBridge.persistenceCapabilitiesVersion())
        assertEquals(0L, noOpBridge.persistenceCapabilitiesBits())

        assertEquals(1, handler.persistenceCapabilitiesVersion())
        // The private contact request scan state is bit 15 (0x8000); the
        // asset-lock sidecars are bits 13, 14, 18 and 19 (0x2000, 0x4000,
        // 0x40000, 0x80000); tracked masternodes are bit 10 (0x400).
        assertEquals(0xcffbfL, handler.persistenceCapabilitiesBits())
        // Android has no pending-contact-crypto callback, so it must not
        // attest that semantic contract.
        assertEquals(0L, handler.persistenceCapabilitiesBits() and 0x40L)
        // Bit 16 (OUTPOINT_LOCKS) is not declared.
        assertEquals(0L, handler.persistenceCapabilitiesBits() and 0x10000L)

        val diagnostic = PlatformWalletPersistenceCapabilities(
            handler.persistenceCapabilitiesVersion(),
            handler.persistenceCapabilitiesBits(),
        )
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.ATOMIC_CHANGESETS))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.INVITATIONS))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.DPNS_NAME_STATES))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.TRACKED_ASSET_LOCKS))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.TRACKED_MASTERNODES))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.CORE_SWEEP_REMOVAL))
        assertTrue(
            diagnostic.contains(PlatformWalletPersistenceCapabilities.PRIVATE_CONTACT_REQUEST_SCAN_STATE),
        )
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_OPERATION_IDS))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_SHIELDED_RECIPIENTS))
        assertTrue(diagnostic.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_IDENTITY_RECIPIENTS))
        assertTrue(
            diagnostic.contains(
                PlatformWalletPersistenceCapabilities.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
            ),
        )
    }

    @Test
    fun sweepSlotDefaultIsTheBenignIgnoreWhateverTheDeclaredBitsSay() {
        // The gate against "declared the bit, never overrode the slot" is
        // not in Kotlin any more: the JNI layer wires the sweep slot only
        // for a bridge whose class overrides the method
        // (`bridge_overrides` in rs-unified-sdk-jni), and Rust derives the
        // effective capability from "slot present AND bit declared" — a
        // declaring-but-not-overriding subclass never gets the slot, so
        // Rust strips the bit and the watermark with it. The inherited
        // body is therefore the benign ignore for every subclass; a runtime
        // bit inspection here would gate one bit out of eleven that all
        // share the declared-but-not-overridden hazard.
        val declaringButNotOverriding = object : NativePersistenceBridge() {
            override fun persistenceCapabilitiesBits(): Long =
                NativePersistenceBridge.CAPABILITY_CORE_SWEEP_REMOVAL
        }
        val nonAttesting = object : NativePersistenceBridge() {}
        val walletId = ByteArray(32) { 1 }
        for (bridge in listOf(declaringButNotOverriding, nonAttesting)) {
            assertEquals(
                0,
                bridge.onWalletChangesetTransactionsSwept(
                    walletId, ByteArray(32) { 2 }, 1, ByteArray(32) { 3 }, ByteArray(0), 0, true, 400,
                ),
            )
        }
        assertEquals(
            "the diagnostic mirror aliases the bridge's declaration, so the two cannot drift",
            NativePersistenceBridge.CAPABILITY_CORE_SWEEP_REMOVAL,
            PlatformWalletPersistenceCapabilities.CORE_SWEEP_REMOVAL,
        )
    }

    // ── Standalone (non-bracketed) writes ─────────────────────────────

    @Test
    fun walletMetadataCreatesTheWalletRow() = runTest {
        assertEquals(0, handler.onPersistWalletMetadata(walletId, testnet, groupId, 1_000_000))

        val wallet = db.walletDao().getByWalletId(walletId)
        assertNotNull(wallet)
        assertEquals(testnet, wallet!!.networkRaw)
        assertEquals(1_000_000, wallet.birthHeight)
        assertTrue(groupId.contentEquals(wallet.walletGroupId))
    }

    @Test
    fun accountRegistrationInsertsAnAccountRow() = runTest {
        // Wallet must exist first (metadata seeds it; registration drops
        // on a missing wallet, matching Swift).
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 3 }

        val code = handler.onPersistAccountRegistration(
            walletId = walletId,
            typeTag = 0, // Standard
            standardTag = 0, // BIP44
            index = 0,
            registrationIndex = 0,
            keyClass = 0,
            userIdentityId = ByteArray(0),
            friendIdentityId = ByteArray(0),
            accountXpubBytes = xpub,
        )
        assertEquals(0, code)

        val accounts = db.accountDao().observeByWallet(walletId).first()
        assertEquals(1, accounts.size)
        assertEquals(0, accounts[0].accountType)
        assertEquals("standardBip44", accounts[0].accountTypeName)
        assertTrue(xpub.contentEquals(accounts[0].accountExtendedPubKeyBytes!!))
    }

    @Test
    fun tokenBalanceCallbackDecodesSignedCarrierAsUnsignedBits() = runTest {
        val identityId = ByteArray(32) { 3 }
        val tokenId = ByteArray(32) { 4 }
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        db.identityDao().upsert(
            IdentityEntity(identityId = identityId, networkRaw = testnet, walletId = walletId),
        )

        assertEquals(
            0,
            handler.onPersistTokenBalanceUpsert(
                walletId = walletId,
                identityId = identityId,
                tokenId = tokenId,
                balance = Long.MIN_VALUE,
            ),
        )

        val stored = db.tokenDao().getBalance(tokenId.toBase58String(), identityId)
        assertEquals(1uL shl 63, stored!!.balance.value)
    }

    // ── Identity-token sync rows (all-zero wallet id, canonical token id) ──

    /** The identity-token sync's identity-scoped sentinel wallet id. */
    private val identitySyncSentinel = ByteArray(32)
    private val devnetContractId = ByteArray(32) { 0x61 }
    private val canonicalTokenId = ByteArray(32) { 0x62 }

    /** A Devnet handler whose canonical-id lookup knows one token: devnetContractId / position 0. */
    private fun devnetSyncHandler() = PlatformWalletPersistenceHandler(
        database = db,
        dispatcher = Dispatchers.Unconfined,
        network = Network.DEVNET,
        canonicalTokenIds = { contractId, position ->
            if (contractId.contentEquals(devnetContractId) && position == 0) {
                canonicalTokenId.toBase58String()
            } else {
                null
            }
        },
    )

    /** Saves a Devnet contract with one token, keyed `contractId || position` as the app does. */
    private suspend fun saveDevnetToken(): ByteArray {
        db.dataContractDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.DataContractEntity(
                id = devnetContractId,
                name = "qa-tok-basic",
                serializedContract = ByteArray(0),
                networkRaw = Network.DEVNET.ffiValue,
            ),
        )
        val localKey = devnetContractId + byteArrayOf(0, 0, 0, 0)
        db.tokenDao().upsertToken(
            org.dashfoundation.dashsdk.persistence.entities.TokenEntity(
                id = localKey,
                contractId = devnetContractId,
                position = 0,
                name = "qabasic",
                baseSupply = "1000000",
            ),
        )
        return localKey
    }

    @Test
    fun shouldLinkASyncedBalanceToTheSavedTokenByItsCanonicalId() = runTest {
        val localKey = saveDevnetToken()
        val identityId = ByteArray(32) { 0x63 }
        db.identityDao().upsert(
            IdentityEntity(identityId = identityId, networkRaw = Network.DEVNET.ffiValue),
        )

        assertEquals(
            0,
            devnetSyncHandler().onPersistTokenBalanceUpsert(
                identitySyncSentinel, identityId, canonicalTokenId, 1_000_000L,
            ),
        )

        val stored = db.tokenDao().getBalance(canonicalTokenId.toBase58String(), identityId)!!
        assertTrue("the row links to the saved token", localKey.contentEquals(stored.tokenRef))
        assertTrue(identityId.contentEquals(stored.identityRef))
        assertEquals(1_000_000uL, stored.balance.value)
        // What the Transfer form reads: the identity's balance matched on the token key.
        val held = db.tokenDao().observeBalancesByIdentity(identityId).first()
            .single { it.tokenRef?.contentEquals(localKey) == true }
        assertEquals(1_000_000uL, held.balance.value)
    }

    @Test
    fun shouldLabelAnIdentityScopedRowWithTheManagersNetwork() = runTest {
        val identityId = ByteArray(32) { 0x64 }

        devnetSyncHandler().onPersistTokenBalanceUpsert(
            identitySyncSentinel, identityId, canonicalTokenId, 7L,
        )

        val stored = db.tokenDao().getBalance(canonicalTokenId.toBase58String(), identityId)!!
        assertEquals(Network.DEVNET.ffiValue, stored.networkRaw)
    }

    @Test
    fun shouldKeepAnotherNetworksRowForTheSameIdentityAndToken() = runTest {
        val identityId = ByteArray(32) { 0x67 }
        val tokenBase58 = canonicalTokenId.toBase58String()
        // The same identity and token ids synced on Testnet into a shared database.
        db.tokenDao().insertBalance(
            TokenBalanceEntity(
                tokenId = tokenBase58,
                identityId = identityId,
                balance = org.dashfoundation.dashsdk.persistence.UInt64Value(5uL),
                networkRaw = testnet,
            ),
        )
        val handler = devnetSyncHandler()

        handler.onPersistTokenBalanceUpsert(identitySyncSentinel, identityId, canonicalTokenId, 7L)

        assertEquals(5uL, db.tokenDao().getBalanceOnNetwork(tokenBase58, identityId, testnet)!!.balance.value)
        assertEquals(
            7uL,
            db.tokenDao().getBalanceOnNetwork(tokenBase58, identityId, Network.DEVNET.ffiValue)!!.balance.value,
        )

        handler.onPersistTokenBalanceRemoval(identitySyncSentinel, identityId, canonicalTokenId)

        assertNull(db.tokenDao().getBalanceOnNetwork(tokenBase58, identityId, Network.DEVNET.ffiValue))
        assertNotNull("the Testnet row is untouched", db.tokenDao().getBalanceOnNetwork(tokenBase58, identityId, testnet))
    }

    @Test
    fun shouldStoreASyncedBalanceForAnIdentityNotSavedLocally() = runTest {
        val identityId = ByteArray(32) { 0x66 }

        assertEquals(
            0,
            devnetSyncHandler().onPersistTokenBalanceUpsert(
                identitySyncSentinel, identityId, canonicalTokenId, 42L,
            ),
        )

        val stored = db.tokenDao().getBalance(canonicalTokenId.toBase58String(), identityId)!!
        assertEquals(42uL, stored.balance.value)
        assertNull("no identity row to reference", stored.identityRef)
    }

    @Test
    fun orchardViewingKeyCallbackUpsertsAndLoadRestoresExactBytes() = runTest {
        val fvk1 = ByteArray(96) { 0x31 }
        val fvk2 = ByteArray(96) { 0x32 }
        assertEquals(0, handler.onPersistShieldedViewingKey(walletId, walletId, 7, fvk1))
        assertEquals(0, handler.onPersistShieldedViewingKey(walletId, walletId, 7, fvk2))

        val rows = handler.onLoadShieldedViewingKeys()
        assertEquals(1, rows.size)
        assertTrue(walletId.contentEquals(rows.single().walletId))
        assertEquals(7, rows.single().accountIndex)
        assertTrue(fvk2.contentEquals(rows.single().fvkBytes))
    }

    @Test
    fun orchardViewingKeyPersistAndLoadFailClosedOnMalformedLength() = runTest {
        assertEquals(
            1,
            handler.onPersistShieldedViewingKey(walletId, walletId, 0, ByteArray(95)),
        )
        assertTrue(db.shieldedDao().getAllViewingKeys().isEmpty())

        // Bypass the validated entity/DAO write path to model an externally
        // corrupted database. Restore must throw into JNI, not return an
        // empty array that would trigger mnemonic fallback.
        db.openHelper.writableDatabase.execSQL(
            "INSERT INTO shielded_viewing_keys " +
                "(walletId, accountIndex, fvkBytes, lastUpdated) VALUES (?, 0, ?, 0)",
            arrayOf(walletId, ByteArray(95)),
        )
        assertThrows(IllegalArgumentException::class.java) {
            handler.onLoadShieldedViewingKeys()
        }
    }

    @Test
    fun orchardViewingKeyLoadExcludesOtherNetworksAndPersistRejectsCrossWalletEntry() = runTest {
        val testnetWallet = ByteArray(32) { 0x51 }
        val mainnetWallet = ByteArray(32) { 0x52 }
        db.walletDao().upsert(WalletEntity(testnetWallet, networkRaw = Network.TESTNET.ffiValue))
        db.walletDao().upsert(WalletEntity(mainnetWallet, networkRaw = Network.MAINNET.ffiValue))
        db.shieldedDao().upsertViewingKey(
            org.dashfoundation.dashsdk.persistence.entities.ShieldedViewingKeyEntity(
                testnetWallet, 0, ByteArray(96) { 1 },
            ),
        )
        db.shieldedDao().upsertViewingKey(
            org.dashfoundation.dashsdk.persistence.entities.ShieldedViewingKeyEntity(
                mainnetWallet, 0, ByteArray(96) { 2 },
            ),
        )
        // A malformed foreign-network row must be excluded in SQL before
        // entity validation, so it cannot poison the locked-network load.
        db.openHelper.writableDatabase.execSQL(
            "INSERT INTO shielded_viewing_keys " +
                "(walletId, accountIndex, fvkBytes, lastUpdated) VALUES (?, 1, ?, 0)",
            arrayOf(mainnetWallet, ByteArray(95)),
        )
        val scoped = PlatformWalletPersistenceHandler(
            database = db,
            dispatcher = Dispatchers.Unconfined,
            network = Network.TESTNET,
        )

        val restored = scoped.onLoadShieldedViewingKeys()
        assertEquals(1, restored.size)
        assertTrue(testnetWallet.contentEquals(restored.single().walletId))
        assertEquals(
            1,
            scoped.onPersistShieldedViewingKey(
                testnetWallet, mainnetWallet, 2, ByteArray(96),
            ),
        )
        assertNull(db.shieldedDao().getViewingKey(mainnetWallet, 2))
        scoped.close()
    }

    @Test
    fun providerRestoreStagingIsPayloadOnlyWalletScopedAndOrderedByBlockPosition() = runTest {
        val siblingWalletId = ByteArray(32) { 0x22 }
        val siblingGroupId = ByteArray(32) { 0x23 }
        registerRestorableProviderAccount(walletId, groupId, accountIndex = 7)
        registerRestorableProviderAccount(siblingWalletId, siblingGroupId, accountIndex = 8)

        // Kotlin-only staging markers: native restore tests must use valid
        // ProReg/ProUp consensus fixtures because Rust authoritatively decodes
        // and will reject these one-byte bodies. Both wallet-A records share a block. Persist them in reverse order
        // to prove restore uses Core's explicit block position, not callback
        // or insertion order. No TXO is created for either payload-only tx.
        persistProviderTransaction(
            walletId, accountIndex = 7, marker = 2, kind = 2,
            blockHeight = 500, blockPosition = 2,
        )
        persistProviderTransaction(
            walletId, accountIndex = 7, marker = 1, kind = 5,
            blockHeight = 500, blockPosition = 1,
        )
        persistProviderTransaction(
            siblingWalletId, accountIndex = 8, marker = 9, kind = 3,
            blockHeight = 499, blockPosition = 0,
        )

        assertTrue(db.txoDao().observeUnspentByWallet(walletId).first().isEmpty())
        val restores = handler.onLoadWalletList().associateBy { it.walletId.first() }
        assertEquals(listOf(1.toByte(), 2.toByte()), restores[1]!!.providerSpecialTxs.map { it.txBytes[0] })
        assertEquals(listOf(9.toByte()), restores[0x22]!!.providerSpecialTxs.map { it.txBytes[0] })
        val first = restores[1]!!.providerSpecialTxs.first()
        assertEquals(500, first.blockHeight)
        assertEquals(1, first.blockPosition)
        assertTrue(first.hasBlockPosition)
        assertEquals(32, first.blockHash.size)
    }

    @Test
    fun providerKindOnStandardAccountDoesNotStageIntoUnrelatedProviderAccount() = runTest {
        registerRestorableProviderAccount(walletId, groupId, accountIndex = 7)
        assertEquals(
            0,
            handler.onPersistAccountRegistration(
                walletId = walletId,
                typeTag = 0,
                standardTag = 0,
                index = 0,
                registrationIndex = 0,
                keyClass = 0,
                userIdentityId = ByteArray(0),
                friendIdentityId = ByteArray(0),
                accountXpubBytes = ByteArray(78) { 0x33 },
            ),
        )

        persistProviderTransaction(
            walletId, accountIndex = 0, marker = 7, kind = 2,
            blockHeight = 600, blockPosition = 0, accountTypeTag = 0,
        )

        // The Standard account's own part in it is recorded; the provider
        // account's restore set does not pick it up.
        val txid = ByteArray(32) { 7 }
        assertEquals(1, db.transactionDao().countInvolvements(txid))
        assertTrue(handler.onLoadWalletList().single().providerSpecialTxs.isEmpty())
    }

    @Test
    fun providerRestoreStagingSkipsOnlyHostStructuralCorruptionBeforeRustDecode() = runTest {
        registerRestorableProviderAccount(walletId, groupId, accountIndex = 7)
        persistProviderTransaction(
            walletId, accountIndex = 7, marker = 4, kind = 4,
            blockHeight = 12, blockPosition = 0,
        )
        // The one-byte body is deliberately only a non-empty staging marker,
        // not a valid provider transaction. Empty consensus bytes and a bad
        // fixed hash are host-structural corruption and are skipped here;
        // Rust must reject this non-empty undecodable marker in its native
        // restore test without crashing.
        persistProviderTransaction(
            walletId, accountIndex = 7, marker = null, kind = 2,
            blockHeight = 13, blockPosition = 0,
        )
        persistProviderTransaction(
            walletId, accountIndex = 7, marker = 6, kind = 3,
            blockHeight = 14, blockPosition = 0, blockHash = ByteArray(31) { 6 },
        )

        val restored = handler.onLoadWalletList().single().providerSpecialTxs
        assertEquals(1, restored.size)
        assertEquals(4.toByte(), restored.single().txBytes.single())
    }

    private fun registerRestorableProviderAccount(
        id: ByteArray,
        group: ByteArray,
        accountIndex: Int,
    ) {
        assertEquals(0, handler.onPersistWalletMetadata(id, testnet, group, 0))
        assertEquals(
            0,
            handler.onPersistAccountRegistration(
                walletId = id,
                typeTag = 9, // ProviderOwnerKeys
                standardTag = 0,
                index = accountIndex,
                registrationIndex = 0,
                keyClass = 0,
                userIdentityId = ByteArray(0),
                friendIdentityId = ByteArray(0),
                accountXpubBytes = ByteArray(78) { accountIndex.toByte() },
            ),
        )
    }

    private fun persistProviderTransaction(
        id: ByteArray,
        accountIndex: Int,
        marker: Int?,
        kind: Int,
        blockHeight: Int,
        blockPosition: Int,
        blockHash: ByteArray = ByteArray(32) { marker?.toByte() ?: 1 },
        accountTypeTag: Byte = 9,
    ) {
        val txid = ByteArray(32) { (marker ?: 0).toByte() }
        assertEquals(
            0,
            recordTransaction(
                handler,
                walletId = id,
                txid = txid,
                txData = marker?.let { byteArrayOf(it.toByte()) } ?: ByteArray(0),
                context = 2,
                blockHeight = blockHeight,
                blockHash = blockHash,
                blockTimestamp = 1_700_000_000,
                direction = 0,
                transactionType = "Provider",
                transactionTypeKind = kind,
                netAmount = 0,
                fee = 0,
                hasFee = false,
                label = "",
                firstSeen = blockHeight.toLong(),
                inputOutpoints = ByteArray(0),
                inputOutpointCount = 0,
                accountTypeTag = accountTypeTag,
                accountStandardTag = 0,
                accountIndex = accountIndex,
                accountRegistrationIndex = 0,
                accountKeyClass = 0,
                accountUserIdentityId = ByteArray(0),
                accountFriendIdentityId = ByteArray(0),
                blockPosition = blockPosition,
                hasBlockPosition = true,
            ),
        )
    }

    // ── Transactional bracketing ──────────────────────────────────────

    @Test
    fun changesetRollbackDiscardsBufferedWrites() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        handler.onChangesetBegin(walletId)
        // A sync-state write buffered inside the round.
        handler.onPersistSyncState(walletId, syncHeight = 500, syncTimestamp = 111, lastKnownRecentBlock = 400)
        // Nothing committed yet.
        assertNull(db.platformAddressDao().getSyncState(walletId))

        handler.onChangesetEnd(walletId, success = false)
        // Rolled back — still nothing.
        assertNull(db.platformAddressDao().getSyncState(walletId))
    }

    @Test
    fun changesetCommitFlushesBufferedWritesAtomically() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        handler.onChangesetBegin(walletId)
        handler.onPersistSyncState(walletId, syncHeight = 900, syncTimestamp = 222, lastKnownRecentBlock = 800)
        // Still buffered.
        assertNull(db.platformAddressDao().getSyncState(walletId))

        assertEquals(0, handler.onChangesetEnd(walletId, success = true))

        val state = db.platformAddressDao().getSyncState(walletId)
        assertNotNull(state)
        assertEquals(900L, state!!.syncHeight)
        assertEquals(222L, state.syncTimestamp)
        assertEquals(800L, state.lastKnownRecentBlock)
        assertEquals(testnet, state.networkRaw)
    }

    /** One wallet's pass must not move another's position, nor undo its rewind for a resync. */
    @Test
    fun shouldKeepEachWalletsAddressPositionApartAndTakeARewindToZero() = runTest {
        val other = ByteArray(32) { 0x5A }
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistWalletMetadata(other, testnet, groupId, 0)
        db.platformAddressDao().upsertSyncState(
            PlatformAddressesSyncStateEntity(legacySyncStateKey(testnet), testnet, 700, 70, 7),
        )
        fun persist(wallet: ByteArray, height: Long) {
            handler.onChangesetBegin(wallet)
            handler.onPersistSyncState(wallet, height, height, height)
            assertEquals(0, handler.onChangesetEnd(wallet, success = true))
        }

        persist(walletId, 900)
        persist(walletId, 0)
        persist(other, 950)

        assertEquals(0L, db.platformAddressDao().getSyncState(walletId)!!.syncHeight)
        assertEquals(950L, db.platformAddressDao().getSyncState(other)!!.syncHeight)
        assertNull(db.platformAddressDao().getSyncState(legacySyncStateKey(testnet)))
    }

    // ── Core wallet changeset ─────────────────────────────────────────

    @Test
    fun walletChangesetHeaderUpdatesSyncedHeight() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 123_456,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(123_456, db.walletDao().getByWalletId(walletId)!!.syncedHeight)
    }

    /**
     * dashpay/platform#4069 (Kotlin half of signature C): the
     * `syncedHeight` watermark is written by [onWalletChangesetHeader]
     * into the SAME buffered transaction as the TXO/tx rows of its
     * changeset. A round that rolls back (`success = false`) must
     * therefore NOT advance the persisted watermark — otherwise the
     * durable watermark could outrun the rows it implies, exactly the
     * "empty-and-scanned after restart" corruption in #4069. Pins the
     * rollback path for the core header specifically (the sibling
     * `changesetRollbackDiscardsBufferedWrites` only covers the
     * platform sync-state write).
     */
    @Test
    fun walletChangesetHeaderDoesNotAdvanceSyncedHeightOnRollback() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        // Establish a committed baseline watermark.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 1_000,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(1_000, db.walletDao().getByWalletId(walletId)!!.syncedHeight)

        // A later round tries to advance the watermark but rolls back.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 2_000,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        handler.onChangesetEnd(walletId, success = false)

        // Watermark stays at the last committed value — never the
        // rolled-back 2_000.
        assertEquals(1_000, db.walletDao().getByWalletId(walletId)!!.syncedHeight)
    }

    @Test
    fun walletChangesetAddsAccountUtxoAndTransaction() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val txid = ByteArray(32) { 9 }

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetAccountBegin(
            walletId = walletId,
            accountIndex = 0,
            typeTag = 0,
            standardTag = 0,
            registrationIndex = 0,
            keyClass = 0,
            userIdentityId = ByteArray(0),
            friendIdentityId = ByteArray(0),
            externalHighestUsed = 5,
            hasExternalHighestUsed = true,
            internalHighestUsed = -1,
            hasInternalHighestUsed = false,
        )
        recordTransaction(
            handler,
            walletId = walletId,
            txid = txid,
            txData = ByteArray(10) { 4 },
            context = 2, // InBlock
            blockHeight = 100,
            blockHash = ByteArray(32) { 7 },
            blockTimestamp = 1_700_000_000,
            direction = 0,
            transactionType = "Standard",
            transactionTypeKind = 0,
            netAmount = 50_000,
            fee = 200,
            hasFee = true,
            label = "",
            firstSeen = 1_699_999_000,
            inputOutpoints = ByteArray(0),
            inputOutpointCount = 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId = walletId,
            txid = txid,
            vout = 0,
            amount = 50_000,
            address = "yTestAddr",
            scriptPubKey = ByteArray(25) { 6 },
            height = 100,
            isCoinbase = false,
            isConfirmed = true,
            isInstantLocked = false,
            isLocked = false,
        )
        handler.onWalletChangesetAccountEnd(walletId, accountIndex = 0)
        handler.onChangesetEnd(walletId, success = true)

        val account = db.accountDao().observeByWallet(walletId).first().single()
        assertEquals(5, account.externalHighestUsed)

        val tx = db.transactionDao().getByTxid(txid)
        assertNotNull(tx)
        assertEquals(50_000, tx!!.netAmount)
        assertEquals(200L, tx.fee)

        val txo = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))
        assertNotNull(txo)
        assertEquals(50_000, txo!!.amount)
        assertTrue(walletId.contentEquals(txo.walletId))
    }

    // ── Address balances (update-only) ────────────────────────────────

    @Test
    fun addressBalanceUpdatesAnExistingPlatformAddressRow() = runTest {
        // Seed a platform-address row (the pool-emit path in production).
        val hash = ByteArray(20) { 8 }
        db.platformAddressDao().upsert(
            PlatformAddressEntity(
                address = "dash1seed",
                addressType = 0,
                addressHash = hash,
                accountIndex = 0,
                addressIndex = 0,
                derivationPath = "m/9'/5'/17'/0'/0'/0",
                walletId = walletId,
            ),
        )

        handler.onChangesetBegin(walletId)
        handler.onPersistAddressBalance(
            walletId = walletId,
            addressType = 0,
            addressHash = hash,
            balance = 12_345,
            nonce = 3,
            accountIndex = 0,
            addressIndex = 0,
            asOfHeight = 777,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.platformAddressDao().getByWalletAndAddressHash(walletId, hash)
        assertNotNull(row)
        assertEquals(12_345, row!!.balance)
        assertEquals(3, row.nonce)
        assertEquals(777, row.lastSeenHeight)
        assertTrue(row.isUsed)
    }

    @Test
    fun addressBalanceConflictPreservesDerivationIndicesAcrossRestart() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )

        // The pool emit owns this immutable address/index mapping.
        val hash = ByteArray(20) { 18 }
        val canonicalPath = "m/9'/5'/17'/2'/0'/7"
        db.platformAddressDao().upsert(
            PlatformAddressEntity(
                address = "dash1conflict",
                addressType = 0,
                addressHash = hash,
                accountIndex = 2,
                addressIndex = 7,
                derivationPath = canonicalPath,
                walletId = walletId,
            ),
        )

        // Conflict-removal can report address A with the competing address
        // B's tuple. The callback updates A's balance snapshot only; B's
        // tuple must never replace A's authoritative derivation identity.
        handler.onChangesetBegin(walletId)
        handler.onPersistAddressBalance(
            walletId = walletId,
            addressType = 0,
            addressHash = hash,
            balance = 0,
            nonce = 0,
            accountIndex = 9,
            addressIndex = 13,
            asOfHeight = 800,
        )
        handler.onChangesetEnd(walletId, success = true)

        val stored = db.platformAddressDao().getByWalletAndAddressHash(walletId, hash)
        assertNotNull(stored)
        assertEquals(2, stored!!.accountIndex)
        assertEquals(7, stored.addressIndex)
        assertEquals(canonicalPath, stored.derivationPath)

        // A fresh handler models process restart. Its restore payload must
        // carry the canonical tuple, not the conflicting callback tuple.
        val restarted = newHandler()
        val restored = restarted.onLoadWalletList().single().platformAddressBalances.single()
        assertEquals(2, restored.accountIndex)
        assertEquals(7, restored.addressIndex)
        assertTrue(hash.contentEquals(restored.addressHash))

        // A later valid credit remains attached to the same canonical row.
        restarted.onChangesetBegin(walletId)
        restarted.onPersistAddressBalance(
            walletId = walletId,
            addressType = 0,
            addressHash = hash,
            balance = 25_000,
            nonce = 1,
            accountIndex = 2,
            addressIndex = 7,
            asOfHeight = 801,
        )
        restarted.onChangesetEnd(walletId, success = true)
        val credited = db.platformAddressDao().getByWalletAndAddressHash(walletId, hash)
        assertNotNull(credited)
        assertEquals(25_000L, credited!!.balance)
        assertEquals(2, credited.accountIndex)
        assertEquals(7, credited.addressIndex)
        assertEquals(canonicalPath, credited.derivationPath)
    }

    @Test
    fun addressBalanceForUnknownHashIsANoOp() = runTest {
        handler.onChangesetBegin(walletId)
        handler.onPersistAddressBalance(
            walletId = walletId,
            addressType = 0,
            addressHash = ByteArray(20) { 44 },
            balance = 1,
            nonce = 0,
            accountIndex = 0,
            addressIndex = 0,
            asOfHeight = 0,
        )
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(db.platformAddressDao().getAllByAddressHash(ByteArray(20) { 44 }).isEmpty())
        assertEquals(0L, db.platformAddressDao().count().first())
    }

    // ── Identities ────────────────────────────────────────────────────

    @Test
    fun identityUpsertWritesRowWithDpnsAndProfile() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 10 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId = walletId,
            identityId = identityId,
            balance = 42_000,
            revision = 2,
            identityIndexIsSome = true,
            identityIndex = 0,
            status = 2,
            walletIdIsSome = true,
            identityWalletId = walletId,
            dpnsNames = arrayOf("Alice"),
            dpnsNamesAcquiredAt = longArrayOf(1_700_000_000_000L),
            dashpayProfilePresent = true,
            dashpayDisplayName = "Alice",
            dashpayBio = null,
            dashpayAvatarUrl = "https://x/y.png",
            dashpayAvatarHash = ByteArray(32) { 5 },
            dashpayAvatarHashPresent = true,
            dashpayAvatarFingerprint = ByteArray(8),
            dashpayAvatarFingerprintPresent = false,
            dashpayPublicMessage = "hi",
        )
        handler.onChangesetEnd(walletId, success = true)

        val identity = db.identityDao().getByIdentityId(identityId)
        assertNotNull(identity)
        assertEquals(42_000, identity!!.balance)
        assertEquals(2, identity.revision)
        assertTrue(walletId.contentEquals(identity.walletId!!))

        val names = db.dpnsNameDao().observeByIdentity(identityId, testnet).first()
        assertEquals(1, names.size)
        assertEquals("Alice", names[0].label)
        assertEquals("a11ce", names[0].normalizedLabel) // A→a, l→1, i→1, lowercased

        val profile = db.dashpayDao().getProfile(testnet, identityId)
        assertNotNull(profile)
        assertEquals("Alice", profile!!.displayName)
        assertEquals("hi", profile.publicMessage)
        assertNotNull(profile.avatarHash)
        assertNull(profile.avatarFingerprint)
    }

    /** Upsert [identityId] with a present own profile carrying the given addresses. */
    private suspend fun persistOwnProfile(
        identityId: ByteArray,
        core: ByteArray?,
        platform: ByteArray?,
        shielded: ByteArray?,
        success: Boolean = true,
    ) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId = walletId,
            identityId = identityId,
            balance = 1,
            revision = 0,
            identityIndexIsSome = true,
            identityIndex = 0,
            status = 2,
            walletIdIsSome = true,
            identityWalletId = walletId,
            dpnsNames = emptyArray(),
            dpnsNamesAcquiredAt = longArrayOf(),
            dashpayProfilePresent = true,
            dashpayDisplayName = "Alice",
            dashpayBio = null,
            dashpayAvatarUrl = null,
            dashpayAvatarHash = ByteArray(32),
            dashpayAvatarHashPresent = false,
            dashpayAvatarFingerprint = ByteArray(8),
            dashpayAvatarFingerprintPresent = false,
            dashpayPublicMessage = null,
            dashpayCorePaymentAddress = core,
            dashpayPlatformPaymentAddress = platform,
            dashpayShieldedAddress = shielded,
        )
        handler.onChangesetEnd(walletId, success = success)
    }

    @Test
    fun shouldPersistTheOwnProfilePaymentAddressesWithTheProfile() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 13 }
        val core = byteArrayOf(0x00) + ByteArray(20) { 1 }
        val shielded = ByteArray(43) { 3 }

        persistOwnProfile(identityId, core, null, shielded)

        val profile = db.dashpayDao().getProfile(testnet, identityId)!!
        assertTrue(core.contentEquals(profile.corePaymentAddress!!))
        assertNull(profile.platformPaymentAddress)
        assertTrue(shielded.contentEquals(profile.shieldedAddress!!))
    }

    @Test
    fun shouldReplaceTheOwnPlatformAddressWithAPostQuantumOneAtItsLength() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 16 }
        val older = byteArrayOf(0x00) + ByteArray(20) { 2 }
        val postQuantum = byteArrayOf(0x03) + ByteArray(32) { 4 }
        persistOwnProfile(identityId, null, older, null)

        persistOwnProfile(identityId, null, postQuantum, null)

        val profile = db.dashpayDao().getProfile(testnet, identityId)!!
        assertEquals(33, profile.platformPaymentAddress!!.size)
        assertTrue(postQuantum.contentEquals(profile.platformPaymentAddress!!))
    }

    @Test
    fun shouldClearAStoredOwnAddressTheNextProfileNoLongerPublishes() = runTest {
        // The identity entry carries the whole profile document, so an
        // address it no longer carries was removed on chain (Swift
        // `PersistentDashpayPaymentAddresses.replace`).
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 14 }
        val core = byteArrayOf(0x00) + ByteArray(20) { 1 }
        val platform = byteArrayOf(0x01) + ByteArray(20) { 2 }
        persistOwnProfile(identityId, core, platform, null)

        persistOwnProfile(identityId, null, platform, null)

        val profile = db.dashpayDao().getProfile(testnet, identityId)!!
        assertNull(profile.corePaymentAddress)
        assertTrue(platform.contentEquals(profile.platformPaymentAddress!!))
    }

    @Test
    fun shouldKeepTheStoredOwnAddressesWhenTheProfileRoundRollsBack() = runTest {
        // The addresses ride the profile row, so a round that fails leaves
        // the profile and its addresses as they were, never half applied.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 15 }
        val core = byteArrayOf(0x00) + ByteArray(20) { 1 }
        persistOwnProfile(identityId, core, null, null)

        persistOwnProfile(identityId, null, byteArrayOf(0x01) + ByteArray(20) { 2 }, null, success = false)

        val profile = db.dashpayDao().getProfile(testnet, identityId)!!
        assertTrue(core.contentEquals(profile.corePaymentAddress!!))
        assertNull(profile.platformPaymentAddress)
    }

    /** An identity round without a profile, [removed] when the profile is gone from Platform. */
    private fun persistWithoutOwnProfile(identityId: ByteArray, removed: Boolean, success: Boolean = true) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, true, 0, 2, true, walletId,
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        if (removed) assertEquals(0, handler.onPersistDashpayProfileRemoval(walletId, identityId))
        handler.onChangesetEnd(walletId, success = success)
    }

    private suspend fun registerRestorableWallet() {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
    }

    private fun restoredOwnProfile() = handler.onLoadWalletList().single().identities.single().dashpayProfile

    @Test
    fun shouldHandTheOwnProfileBackAtTheLoadWithEveryStoredField() = runTest {
        // dashpay/platform#8274: without the row the wallet reads the own
        // profile as absent until the first DashPay sync.
        registerRestorableWallet()
        val identityId = ByteArray(32) { 17 }
        val core = byteArrayOf(0x00) + ByteArray(20) { 1 }
        val postQuantum = byteArrayOf(0x02) + ByteArray(32) { 4 }
        val shielded = ByteArray(43) { 3 }
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, true, 0, 2, true, walletId,
            emptyArray(), longArrayOf(), true, "Alice", "bio", "https://x/a.png",
            ByteArray(32) { 5 }, true, ByteArray(8) { 6 }, true, "gm",
            core, postQuantum, shielded,
        )
        handler.onChangesetEnd(walletId, success = true)

        val own = restoredOwnProfile()!!
        assertTrue(identityId.contentEquals(own.contactId))
        assertEquals("Alice", own.displayName)
        assertEquals("bio", own.bio)
        assertEquals("https://x/a.png", own.avatarUrl)
        assertEquals("gm", own.publicMessage)
        assertTrue(ByteArray(32) { 5 }.contentEquals(own.avatarHash))
        assertTrue(ByteArray(8) { 6 }.contentEquals(own.avatarFingerprint))
        assertTrue(core.contentEquals(own.corePaymentAddress))
        assertTrue(postQuantum.contentEquals(own.platformPaymentAddress))
        assertTrue(shielded.contentEquals(own.shieldedAddress))
    }

    @Test
    fun shouldHandBackOnlyTheFieldsTheOwnProfileHas() = runTest {
        registerRestorableWallet()
        persistOwnProfile(ByteArray(32) { 18 }, null, null, null)

        val own = restoredOwnProfile()!!
        assertEquals("Alice", own.displayName)
        assertNull(own.bio)
        assertNull(own.avatarUrl)
        assertNull(own.publicMessage)
        assertNull(own.avatarHash)
        assertNull(own.avatarFingerprint)
        assertNull(own.corePaymentAddress)
        assertNull(own.platformPaymentAddress)
        assertNull(own.shieldedAddress)
    }

    @Test
    fun shouldHandBackNoOwnProfileThatWasNeverReadOrWasRemoved() = runTest {
        registerRestorableWallet()
        val identityId = ByteArray(32) { 19 }
        persistWithoutOwnProfile(identityId, removed = false)
        assertNull("never read", restoredOwnProfile())

        persistOwnProfile(identityId, null, null, null)
        persistWithoutOwnProfile(identityId, removed = false)
        assertNotNull("a round without the profile is no removal", restoredOwnProfile())

        persistWithoutOwnProfile(identityId, removed = true, success = false)
        assertNotNull("a round that rolls back removes nothing", restoredOwnProfile())

        persistWithoutOwnProfile(identityId, removed = true)
        assertNull("removed", restoredOwnProfile())
        assertNull(db.dashpayDao().getProfile(testnet, identityId))
    }

    @Test
    fun identityDpnsSnapshotRemovesStaleOwnedLabels() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 12 }

        fun persistSnapshot(vararg names: String) {
            handler.onChangesetBegin(walletId)
            handler.onPersistIdentityUpsert(
                walletId, identityId, 1, 0, false, 0, 0, true, walletId,
                names.toList().toTypedArray(), LongArray(names.size), false, null, null, null,
                ByteArray(32), false, ByteArray(8), false, null,
            )
            handler.onChangesetEnd(walletId, success = true)
        }

        persistSnapshot("Alice", "Bob")
        assertEquals(2, db.dpnsNameDao().observeByIdentity(identityId, testnet).first().size)

        persistSnapshot("Alice")
        val current = db.dpnsNameDao().observeByIdentity(identityId, testnet).first()
        assertEquals(listOf("Alice"), current.map { it.label })
        assertEquals(1, db.dpnsNameDao().observeMarketplaceByIdentity(identityId, testnet).first().size)
    }

    @Test
    fun marketplaceStateRetainsDepartedNameAndCanClearIt() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 13 }
        val documentId = ByteArray(32) { 14 }
        val buyerId = ByteArray(32) { 15 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, false, 0, 0, true, walletId,
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onPersistDpnsNameState(
            walletId = walletId,
            documentId = documentId,
            walletIdentityId = identityId,
            hasCounterparty = true,
            counterpartyId = buyerId,
            label = "Alice",
            normalizedLabel = "a11ce",
            normalizedParentDomainName = "dash",
            hasPrice = false,
            priceCredits = 0,
            status = 1,
            createdAtMs = 100,
            updatedAtMs = 200,
            transferredAtMs = 300,
            lastSyncedAtMs = 400,
        )
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(db.dpnsNameDao().observeByIdentity(identityId, testnet).first().isEmpty())
        val retained = db.dpnsNameDao().observeMarketplaceByIdentity(identityId, testnet).first().single()
        assertTrue(documentId.contentEquals(retained.documentId!!))
        assertFalse(retained.isOwned)
        assertEquals(1, retained.saleStatusRaw)
        assertTrue(buyerId.contentEquals(retained.counterpartyIdentityId!!))
        assertEquals(100L, retained.documentCreatedAtMs)
        assertEquals(200L, retained.documentUpdatedAtMs)
        assertEquals(300L, retained.documentTransferredAtMs)
        assertEquals(400L, retained.marketplaceUpdatedAt)

        handler.onChangesetBegin(walletId)
        handler.onRemoveDpnsNameState(walletId, documentId, identityId)
        handler.onChangesetEnd(walletId, success = true)
        assertNull(db.dpnsNameDao().getByDocumentId(documentId))
        val labelCache = db.dpnsNameDao().observeMarketplaceByIdentity(identityId, testnet).first().single()
        assertEquals("Alice", labelCache.label)
        assertFalse(labelCache.isOwned)
        assertNull(labelCache.documentId)
        assertNull(labelCache.priceCredits)
        assertEquals(0, labelCache.saleStatusRaw)
        assertNull(labelCache.counterpartyIdentityId)
        assertEquals(0L, labelCache.documentCreatedAtMs)
        assertEquals(0L, labelCache.documentUpdatedAtMs)
        assertEquals(0L, labelCache.documentTransferredAtMs)
        assertEquals(0L, labelCache.marketplaceUpdatedAt)
    }

    @Test
    fun marketplaceStateSkipsUnknownIdentityWithoutRollingBackRound() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val missingIdentityId = ByteArray(32) { 16 }
        val documentId = ByteArray(32) { 17 }

        handler.onChangesetBegin(walletId)
        assertEquals(
            0,
            handler.onPersistDpnsNameState(
                walletId = walletId,
                documentId = documentId,
                walletIdentityId = missingIdentityId,
                hasCounterparty = false,
                counterpartyId = ByteArray(32),
                label = "Orphan",
                normalizedLabel = "0rphan",
                normalizedParentDomainName = "dash",
                hasPrice = false,
                priceCredits = 0,
                status = 0,
                createdAtMs = 100,
                updatedAtMs = 200,
                transferredAtMs = 0,
                lastSyncedAtMs = 300,
            ),
        )
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))

        assertNull(db.dpnsNameDao().getByDocumentId(documentId))
    }

    @Test
    fun identityRemovalDeletesTheRow() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 11 }
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, false, 0, 0, false, ByteArray(32),
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertNotNull(db.identityDao().getByIdentityId(identityId))

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityRemoval(walletId, identityId)
        handler.onChangesetEnd(walletId, success = true)
        assertNull(db.identityDao().getByIdentityId(identityId))
    }

    @Test
    fun shouldDeleteNoOtherNetworksBalancesOnAPersistedRemovalWithoutAWalletRow() = runTest {
        val scoped = PlatformWalletPersistenceHandler(
            db, Dispatchers.Unconfined, network = org.dashfoundation.dashsdk.Network.TESTNET,
        )
        val unscoped = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
        val identityId = ByteArray(32) { 27 }
        val noWallet = ByteArray(32) { 28 }
        for (networkRaw in listOf(0, testnet)) {
            db.tokenDao().insertBalance(
                TokenBalanceEntity(
                    tokenId = "token",
                    identityId = identityId,
                    balance = UInt64Value(3u),
                    networkRaw = networkRaw,
                ),
            )
        }

        // No wallet row: the manager's network scopes the delete.
        scoped.onChangesetBegin(noWallet)
        scoped.onPersistIdentityRemoval(noWallet, identityId)
        scoped.onChangesetEnd(noWallet, success = true)
        assertNull(db.tokenDao().getBalanceOnNetwork("token", identityId, testnet))
        assertNotNull(db.tokenDao().getBalanceOnNetwork("token", identityId, 0))

        // No network known at all: no balance is deleted.
        unscoped.onChangesetBegin(noWallet)
        unscoped.onPersistIdentityRemoval(noWallet, identityId)
        unscoped.onChangesetEnd(noWallet, success = true)
        assertNotNull(db.tokenDao().getBalanceOnNetwork("token", identityId, 0))
    }

    // ── Identity-key private-key derivation (item 1) ──────────────────

    /**
     * Records the [PrivateKeyDeriver] calls and returns a canned
     * identifier — stands in for the native/Keystore-backed
     * `IdentityKeyPrivateKeyDeriver` so the handler's derive→persist wiring
     * is exercised without a live FFI / Android Keystore.
     */
    private class FakeDeriver(private val id: String? = "privkey.deadbeef") : PrivateKeyDeriver {
        val calls = mutableListOf<Triple<ByteArray, Int, Int>>()
        val keyTypes = mutableListOf<Int>()
        var lastPublicKey: ByteArray? = null
        val deletedAliases = mutableListOf<String>()

        /** Aliases that existed BEFORE the round (app-stored, re-derives). */
        val preExisting = mutableSetOf<String>()

        /** Simulate an atomic DataStore deletion failure. */
        var failDeletions = false

        override fun deriveAndStore(
            walletId: ByteArray,
            publicKeyData: ByteArray,
            identityIndex: Int,
            keyIndex: Int,
            keyType: Int,
            force: Boolean,
        ): DerivedKeyStoreResult? {
            calls.add(Triple(walletId, identityIndex, keyIndex))
            keyTypes.add(keyType)
            lastPublicKey = publicKeyData
            val pubkeyHex = publicKeyData.toHex()
            return id?.let { DerivedKeyStoreResult(it, wasNewlyCreated = pubkeyHex !in preExisting) }
        }

        /** Aliases a SIBLING wallet's durable owner index claims. */
        val ownedByAnotherWallet = mutableSetOf<String>()

        override fun deleteUnownedStored(
            pubkeyHexes: Collection<String>,
            excludingWalletId: ByteArray,
        ): Set<String> {
            if (failDeletions) throw IllegalStateException("simulated DataStore edit failure")
            val toDelete = pubkeyHexes.filterTo(mutableSetOf()) { it !in ownedByAnotherWallet }
            deletedAliases.addAll(toDelete)
            return toDelete
        }
    }

    /** Seed the wallet + identity rows a public-key row FKs onto. */
    private suspend fun seedIdentity(identityId: ByteArray) {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, true, 0, 2, true, walletId,
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun identityKeyUpsertDerivesAndRecordsPrivateKeyIdentifier() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 12 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 7 }

        handler.onChangesetBegin(walletId)
        val code = handler.onPersistIdentityKeyUpsert(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            purpose = 0,
            securityLevel = 0,
            keyType = 0,
            readOnly = false,
            disabledAtIsSome = false,
            disabledAt = 0,
            publicKeyData = pubkey,
            publicKeyHash = ByteArray(20),
            walletIdIsSome = true,
            keyWalletId = walletId,
            derivationIndicesIsSome = true,
            identityIndex = 3,
            keyIndex = 5,
            contractBoundsKind = 0,
            contractBoundsId = ByteArray(32),
            contractBoundsDocumentType = null,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(0, code)

        // Deriver invoked once with the persisted breadcrumb + pubkey.
        assertEquals(1, deriver.calls.size)
        assertTrue(walletId.contentEquals(deriver.calls[0].first))
        assertEquals(3, deriver.calls[0].second)
        assertEquals(5, deriver.calls[0].third)
        assertTrue(pubkey.contentEquals(deriver.lastPublicKey!!))

        // The row records the identifier the deriver returned.
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNotNull(row)
        assertEquals("privkey.deadbeef", row!!.privateKeyKeychainIdentifier)
    }

    /**
     * The deriver gets the key type of the key's row, so Rust derives a
     * post-quantum key by its type (the hardened tree) and an ECDSA key on
     * the ECDSA path; Kotlin chooses no path.
     */
    @Test
    fun identityKeyUpsertHandsTheDeriverTheKeysType() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 17 }
        seedIdentity(identityId)

        // ECDSA_HASH160, ML_DSA_65, SLH_DSA_SHA2_128S, ML_DSA_65_HASH256.
        val keyTypes = listOf(2, 5, 8, 9)
        handler.onChangesetBegin(walletId)
        keyTypes.forEachIndexed { keyId, keyType ->
            handler.onPersistIdentityKeyUpsert(
                walletId, identityId, keyId, 0, 0, keyType.toByte(), false, false, 0,
                ByteArray(33) { (40 + keyId).toByte() }, ByteArray(20), true, walletId,
                true, 3, keyId, 0, ByteArray(32), null,
            )
        }
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(keyTypes, deriver.keyTypes)
    }

    /**
     * Rust deriving another key at the slot (the production deriver's
     * [org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException])
     * stores nothing: the key persists watch-only with a pending entry that
     * names the mismatch, as any failed derive does.
     */
    @Test
    fun identityKeyUpsertWhoseDerivedKeyIsAnotherKeyStaysWatchOnlyAndPending() = runTest {
        val deriver = object : PrivateKeyDeriver {
            override fun deriveAndStore(
                walletId: ByteArray,
                publicKeyData: ByteArray,
                identityIndex: Int,
                keyIndex: Int,
                keyType: Int,
                force: Boolean,
            ): DerivedKeyStoreResult =
                throw org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException(
                    "not the identity key",
                )

            override fun deleteUnownedStored(
                pubkeyHexes: Collection<String>,
                excludingWalletId: ByteArray,
            ): Set<String> = emptySet()
        }
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 18 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 19 }
        upsertIdentityKey(pubkey, identityId)

        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNull(row!!.privateKeyKeychainIdentifier)
        assertEquals("not the identity key", handler.pendingWithData(pubkey.toHex())!!.reason)
    }

    @Test
    fun identityKeyUpsertStaysWatchOnlyWithoutDeriver() = runTest {
        // Default handler has no deriver — keys stay watch-only.
        val identityId = ByteArray(32) { 13 }
        seedIdentity(identityId)

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            ByteArray(33) { 8 }, ByteArray(20), true, walletId,
            true, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNotNull(row)
        assertNull(row!!.privateKeyKeychainIdentifier)
    }

    @Test
    fun identityKeyUpsertSkipsDeriveForWatchOnlyKey() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 14 }
        seedIdentity(identityId)

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, /* readOnly = */ true, false, 0,
            ByteArray(33) { 9 }, ByteArray(20), true, walletId,
            /* derivationIndicesIsSome = */ false, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        // No breadcrumb ⇒ deriver never consulted (the key's read-only flag
        // plays no part; see the next test).
        assertTrue(deriver.calls.isEmpty())
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNull(row!!.privateKeyKeychainIdentifier)
    }

    /**
     * A key's on-chain `readOnly` flag does not stop its private key from
     * being derived and stored: a read-only key still signs (dpp's
     * `test_read_only_transfer_key_can_sign`), so a read-only key with a
     * breadcrumb goes to the deriver, by its type, like any other.
     */
    @Test
    fun readOnlyIdentityKeyWithABreadcrumbIsDerivedAndStored() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 25 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 26 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 3, 0, 5, /* readOnly = */ true, false, 0,
            pubkey, ByteArray(20), true, walletId,
            /* derivationIndicesIsSome = */ true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(1, deriver.calls.size)
        assertEquals(listOf(5), deriver.keyTypes)
        val row = keyRow(identityId, 0)
        assertTrue(row.readOnly)
        assertEquals("privkey.deadbeef", row.privateKeyKeychainIdentifier)
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
    }

    @Test
    fun rolledBackRoundScrubsDeriverWrittenAliases() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 15 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 10 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 0, 0, 0, ByteArray(32), null,
        )
        // The alias write happened immediately; the row is only buffered —
        // this is the gap the pending-alias fence covers.
        assertEquals(setOf(pubkey.toHex()), handler.pendingAliasesFor(walletId))

        handler.onChangesetEnd(walletId, success = false)

        // The rolled-back round deleted the alias it wrote (its row never
        // committed) and dropped the tracking record.
        assertEquals(listOf(pubkey.toHex()), deriver.deletedAliases)
        assertTrue(handler.pendingAliasesFor(walletId).isEmpty())
        assertNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0))
    }

    @Test
    fun rolledBackRoundDoesNotScrubPreExistingAliases() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 17 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 12 }
        // The alias predates the round (add-key flows store the scalar
        // before Rust persistence begins; disable_keys re-emits
        // breadcrumbs for existing keys) — a re-derive overwrite must not
        // become a rollback-deletion candidate.
        deriver.preExisting.add(pubkey.toHex())

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 0, 0, 0, ByteArray(32), null,
        )
        assertTrue(handler.pendingAliasesFor(walletId).isEmpty())
        handler.onChangesetEnd(walletId, success = false)

        assertTrue(deriver.deletedAliases.isEmpty())
    }

    @Test
    fun failedAliasDeletionRetainsCleanupStateUntilRetrySucceeds() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 18 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 13 }

        deriver.failDeletions = true
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = false)

        // Deletion failed atomically: nothing was deleted, and the cleanup
        // record survives so the wallet-deletion sweep (or a retry) can
        // still find the orphan — never silently dropped.
        assertTrue(deriver.deletedAliases.isEmpty())
        assertEquals(setOf(pubkey.toHex()), handler.pendingAliasesFor(walletId))

        // The next round retries the orphan cleanup and succeeds.
        deriver.failDeletions = false
        handler.onChangesetBegin(walletId)
        assertEquals(listOf(pubkey.toHex()), deriver.deletedAliases)
        assertTrue(handler.pendingAliasesFor(walletId).isEmpty())
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun committedRoundKeepsDeriverWrittenAliases() = runTest {
        val deriver = FakeDeriver()
        handler = newHandler(deriver)

        val identityId = ByteArray(32) { 16 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 11 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Committed rows make the alias discoverable — nothing scrubbed,
        // tracking dropped, identifier recorded on the row.
        assertTrue(deriver.deletedAliases.isEmpty())
        assertTrue(handler.pendingAliasesFor(walletId).isEmpty())
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey.deadbeef", row!!.privateKeyKeychainIdentifier)
    }

    // ── Pending identity keys (dashpay/platform#4053: no silent skip) ──

    /** Deriver that always throws — the derive/storage-failure path. */
    private class ThrowingDeriver : PrivateKeyDeriver {
        override fun deriveAndStore(
            walletId: ByteArray,
            publicKeyData: ByteArray,
            identityIndex: Int,
            keyIndex: Int,
            keyType: Int,
            force: Boolean,
        ): DerivedKeyStoreResult = throw IllegalStateException("keystore unavailable")

        override fun deleteUnownedStored(
            pubkeyHexes: Collection<String>,
            excludingWalletId: ByteArray,
        ): Set<String> = emptySet()
    }

    private fun upsertIdentityKey(pubkey: ByteArray, identityId: ByteArray) {
        upsertIdentityKeyWithKeyId(pubkey, identityId, keyId = 0)
    }

    private fun upsertIdentityKeyWithKeyId(pubkey: ByteArray, identityId: ByteArray, keyId: Int) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, keyId, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    /**
     * Upsert key [keyId] of [identityId], of [keyType] with [keyData], its
     * slot 3/5 recorded, in a round of its own or, with [inOpenRound], in the
     * round the caller opened.
     */
    private fun upsertTypedKey(
        identityId: ByteArray,
        keyId: Int,
        keyType: Int,
        keyData: ByteArray,
        inOpenRound: Boolean = false,
    ) {
        if (!inOpenRound) handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, keyId, 0, 0, keyType.toByte(), false, false, 0,
            keyData, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        if (!inOpenRound) handler.onChangesetEnd(walletId, success = true)
    }

    /**
     * The pending entry whose public key data is [hex], for the tests that
     * hold one identity key per data. Fails when two identity keys with that
     * data are pending: the map has an entry per identity key.
     */
    private fun PlatformWalletPersistenceHandler.pendingWithData(
        hex: String,
    ): PlatformWalletPersistenceHandler.PendingIdentityKey? {
        val matching = pendingIdentityKeys.value.values.filter { it.publicKeyHex == hex }
        assertTrue("more than one pending key holds $hex: $matching", matching.size <= 1)
        return matching.firstOrNull()
    }

    /**
     * A deriver that answers each call with the next of [outcomes], so a test
     * scripts one upsert's result after another.
     */
    private class ScriptedDeriver(vararg outcomes: () -> DerivedKeyStoreResult?) : PrivateKeyDeriver {
        private val queue = ArrayDeque(outcomes.toList())

        override fun deriveAndStore(
            walletId: ByteArray,
            publicKeyData: ByteArray,
            identityIndex: Int,
            keyIndex: Int,
            keyType: Int,
            force: Boolean,
        ): DerivedKeyStoreResult? = queue.removeFirst().invoke()

        override fun deleteUnownedStored(
            pubkeyHexes: Collection<String>,
            excludingWalletId: ByteArray,
        ): Set<String> = emptySet()
    }

    /** [ScriptedDeriver] outcome: the derive fails, so the key asks for a repair. */
    private val DERIVE_FAILS: () -> DerivedKeyStoreResult? = { throw IllegalStateException("no key") }

    /** [ScriptedDeriver] outcome: the key's private key is stored. */
    private val STORED: () -> DerivedKeyStoreResult? = {
        DerivedKeyStoreResult("privkey.stored", wasNewlyCreated = false)
    }

    /**
     * [ScriptedDeriver] outcome: the stored copy cannot be checked now, and
     * is left for a later check (the production deriver's answer to a locked
     * device or a key type Rust cannot check).
     */
    private val COPY_LEFT_UNCHECKED: () -> DerivedKeyStoreResult? = {
        throw org.dashfoundation.dashsdk.security.IdentityKeyStoredEntryUnresolvedException(
            "the stored copy cannot be checked now",
            leftUnchecked = true,
        )
    }

    @Test
    fun derivationFailureIsRecordedAsAPendingIdentityKey() = runTest {
        handler = newHandler(ThrowingDeriver())

        val identityId = ByteArray(32) { 15 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 10 }
        upsertIdentityKey(pubkey, identityId)

        // The key row persists watch-only (no identifier) — same as before…
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNotNull(row)
        assertNull(row!!.privateKeyKeychainIdentifier)

        // …but the failure is now queryable instead of silent, under the
        // identity key Rust named: its wallet, identity, key id and type.
        val ref = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletIdHex = walletId.toHex(),
            identityIdBase58 = identityId.toBase58String(),
            keyId = 0,
            keyType = 0,
        )
        val pending = handler.pendingIdentityKeys.value
        assertEquals(setOf(ref), pending.keys)
        val entry = pending[ref]
        assertNotNull("expected a pending entry for the failed key", entry)
        assertEquals(walletId.toHex(), entry!!.walletIdHex)
        assertEquals(identityId.toBase58String(), entry.identityIdBase58)
        assertEquals(0, entry.keyId)
        assertEquals(0, entry.keyType)
        assertEquals(pubkey.toHex(), entry.publicKeyHex)
        assertEquals(ref, entry.ref)
        assertEquals(3, entry.identityIndex)
        assertEquals(5, entry.keyIndex)
        assertEquals("keystore unavailable", entry.reason)
    }

    @Test
    fun deriverReturningNullIsAlsoRecordedAsPending() = runTest {
        handler = PlatformWalletPersistenceHandler(
            db, Dispatchers.Unconfined, FakeDeriver(id = null),
        )

        val identityId = ByteArray(32) { 16 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 11 }
        upsertIdentityKey(pubkey, identityId)

        val entry = handler.pendingWithData(pubkey.toHex())
        assertNotNull(entry)
        assertEquals("deriver returned no storage identifier", entry!!.reason)
    }

    @Test
    fun laterSuccessfulDeriveClearsThePendingEntry() = runTest {
        // First round fails…
        var boom = true
        val flaky = object : PrivateKeyDeriver {
            override fun deriveAndStore(
                walletId: ByteArray,
                publicKeyData: ByteArray,
                identityIndex: Int,
                keyIndex: Int,
                keyType: Int,
                force: Boolean,
            ): DerivedKeyStoreResult =
                if (boom) {
                    throw IllegalStateException("transient")
                } else {
                    DerivedKeyStoreResult("privkey.cafebabe", wasNewlyCreated = true)
                }

            override fun deleteUnownedStored(
                pubkeyHexes: Collection<String>,
                excludingWalletId: ByteArray,
            ): Set<String> = emptySet()
        }
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined, flaky)

        val identityId = ByteArray(32) { 17 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 12 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        // …a re-persist (e.g. the next sync round) succeeds and clears it.
        boom = false
        upsertIdentityKey(pubkey, identityId)
        assertNull(handler.pendingWithData(pubkey.toHex()))
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey.cafebabe", row!!.privateKeyKeychainIdentifier)
    }

    @Test
    fun markIdentityKeyRepairedClearsThePendingEntry() = runTest {
        // A derive failure records the key as pending…
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 18 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 13 }
        upsertIdentityKey(pubkey, identityId)
        val ref = handler.pendingWithData(pubkey.toHex())!!.ref

        // …and a successful out-of-band repair (PlatformWalletManager.repairIdentityKey
        // stores directly through the deriver, never re-firing onPersistIdentityKeyUpsert)
        // clears it via this hook.
        handler.markIdentityKeyRepaired(ref)
        assertNull(handler.pendingWithData(pubkey.toHex()))

        // Idempotent: a second clear (or one for an unknown key) is a no-op.
        handler.markIdentityKeyRepaired(ref)
        handler.markIdentityKeyRepaired(ref.copy(keyId = 99))
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
    }

    @Test
    fun identityKeyRemovalClearsThePendingEntry() = runTest {
        // dashpay/platform#4183 review: a pending-repair entry must not outlive
        // the key it describes. A derive failure records the key as pending;
        // removing that key (onPersistIdentityKeyRemoval) must drop the now-
        // phantom entry — a repair could never re-derive a key into an identity
        // that no longer carries it.
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 20 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 15 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        // A committed removal round deletes the row AND clears the pending entry.
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyRemoval(walletId, identityId, 0)
        handler.onChangesetEnd(walletId, success = true)

        assertNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0))
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
    }

    @Test
    fun rolledBackIdentityKeyRemovalKeepsThePendingEntry() = runTest {
        // The removal's pending-clear is staged with the round (mirroring the
        // upsert path): an aborted round discards both the row deletion and the
        // pending-clear, so the pre-round pending entry survives untouched.
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 21 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 16 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyRemoval(walletId, identityId, 0)
        handler.onChangesetEnd(walletId, success = false)

        assertNotNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0))
        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    @Test
    fun identityRemovalClearsEveryPendingEntryForThatIdentity() = runTest {
        // dashpay/platform#4183 review: deleting an identity cascades away ALL
        // of its public-key rows, so every pending-repair entry for that
        // identity is a phantom afterwards — a repair could never re-derive a
        // key into an identity that no longer exists. All of them must clear
        // (not just one keyId, as onPersistIdentityKeyRemoval handles).
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 22 }
        seedIdentity(identityId)
        // Two watch-only keys under the same identity, different keyIds.
        val pubkey0 = ByteArray(33) { 17 }
        val pubkey1 = ByteArray(33) { 18 }
        upsertIdentityKeyWithKeyId(pubkey0, identityId, keyId = 0)
        upsertIdentityKeyWithKeyId(pubkey1, identityId, keyId = 1)
        assertEquals(2, handler.pendingIdentityKeys.value.size)

        // A committed identity-removal round deletes the rows AND clears every
        // pending entry for the identity.
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityRemoval(walletId, identityId)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
    }

    @Test
    fun rolledBackIdentityRemovalKeepsThePendingEntries() = runTest {
        // The identity-removal pending-clear is staged with the round: an
        // aborted round discards both the identity deletion and the clear, so
        // the pre-round pending entry survives untouched.
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 23 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 19 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityRemoval(walletId, identityId)
        handler.onChangesetEnd(walletId, success = false)

        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    @Test
    fun walletDeletionClearsWalletScopedPendingEntries() = runTest {
        // dashpay/platform#4183 review: a wallet wipe cascades away all of its
        // identities and their public-key rows, so every pending-repair entry
        // scoped to that wallet is a phantom afterwards. deleteWalletData must
        // prune them (Room's cascade cannot mutate the process-local
        // StateFlow).
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 24 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 20 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        handler.deleteWalletData(walletId)

        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
    }

    /**
     * Regression (dashpay/platform#4060, finding de3cf44a71fc): the pending
     * record is staged with the round, not published mid-round — the
     * watch-only row it describes is only buffered until [onChangesetEnd],
     * so an aborted round (which discards that row) must leave no phantom
     * pending entry behind.
     */
    @Test
    fun abortedRoundLeavesNoPhantomPendingKeyState() = runTest {
        handler = newHandler(ThrowingDeriver())

        val identityId = ByteArray(32) { 19 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 14 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        // Mid-round the record is only STAGED: the watch-only row it
        // describes has not committed yet.
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())

        handler.onChangesetEnd(walletId, success = false)

        // The aborted round discarded the watch-only row — its staged
        // pending entry must vanish with it, not survive as a phantom.
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        assertNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0))

        // The same failure in a round that COMMITS still publishes.
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    /**
     * Regression (dashpay/platform#4060, finding de3cf44a71fc), the converse
     * flow: an earlier watch-only key is pending; a retry round derives
     * successfully (staging the clear) but then ABORTS. Rollback's alias
     * cleanup deletes the newly stored scalar, so the old watch-only row —
     * still the persisted truth — must keep its repair signal instead of
     * losing it to a mid-round clear.
     */
    @Test
    fun abortedRetryRoundPreservesThePendingRepairSignal() = runTest {
        var boom = true
        val flaky = object : PrivateKeyDeriver {
            val deletedAliases = mutableListOf<String>()

            override fun deriveAndStore(
                walletId: ByteArray,
                publicKeyData: ByteArray,
                identityIndex: Int,
                keyIndex: Int,
                keyType: Int,
                force: Boolean,
            ): DerivedKeyStoreResult =
                if (boom) {
                    throw IllegalStateException("transient")
                } else {
                    DerivedKeyStoreResult("privkey.cafebabe", wasNewlyCreated = true)
                }

            override fun deleteUnownedStored(
                pubkeyHexes: Collection<String>,
                excludingWalletId: ByteArray,
            ): Set<String> {
                deletedAliases.addAll(pubkeyHexes)
                return pubkeyHexes.toSet()
            }
        }
        handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined, flaky)

        val identityId = ByteArray(32) { 20 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 15 }

        // A committed failing round records the watch-only key as pending.
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        // The retry round derives + stores successfully (the clear is
        // staged)… and then the round rolls back.
        boom = false
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = false)

        // Rollback scrubbed the round's newly stored scalar; the old
        // watch-only row is still the persisted truth, so the repair signal
        // must survive the aborted round's staged clear.
        assertEquals(listOf(pubkey.toHex()), flaky.deletedAliases)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    // ── Pending-key reconstruction after restart (#4060 finding 5) ─────

    @Test
    fun reconstructionSeedsPendingFromBreadcrumbRowsWithNullIdentifier() = runTest {
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 21 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 12 }
        upsertIdentityKey(pubkey, identityId) // derive fails → watch-only + breadcrumbs

        // Model a process restart: a fresh handler starts with an empty
        // in-memory map, then rebuilds it from the durable rows.
        val restarted = newHandler()
        assertTrue(restarted.pendingIdentityKeys.value.isEmpty())
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> false },
            nowMs = 42L,
        )

        val entry = restarted.pendingWithData(pubkey.toHex())
        assertNotNull("breadcrumb row with null identifier must re-seed", entry)
        assertEquals(walletId.toHex(), entry!!.walletIdHex)
        assertEquals(identityId.toBase58String(), entry.identityIdBase58)
        assertEquals(0, entry.keyId)
        assertEquals(3, entry.identityIndex)
        assertEquals(5, entry.keyIndex)
        assertEquals("reconstructed from persistence after restart", entry.reason)
        assertEquals(42L, entry.failedAtMs)
    }

    @Test
    fun reconstructionSeedsStrandedBlobRowsDespiteRecordedIdentifier() = runTest {
        // The derive SUCCEEDED at persist time (identifier recorded), but the
        // stored blob no longer passes the cheap capability check — e.g. the
        // Keystore keypair was replaced. The repair slot must resurface.
        handler = newHandler(FakeDeriver())
        val identityId = ByteArray(32) { 22 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 13 }
        upsertIdentityKey(pubkey, identityId)
        assertTrue(handler.pendingIdentityKeys.value.isEmpty()) // healthy at persist time

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> false }, // blob stranded
        )
        assertNotNull(restarted.pendingWithData(pubkey.toHex()))
    }

    /**
     * A read-only key with breadcrumbs whose private key is not usable seeds
     * a pending repair after restart like any other: the on-chain flag does
     * not forbid signing, so it is no reason to leave the key unrepaired.
     */
    @Test
    fun reconstructionSeedsAReadOnlyBreadcrumbRowLikeAnyOther() = runTest {
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 27 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 28 }
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 3, 0, 0, /* readOnly = */ true, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
        // The failed derive already records it in this process.
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> false },
        )
        val entry = restarted.pendingWithData(pubkey.toHex())
        assertNotNull("a read-only breadcrumb row must re-seed", entry)
        assertEquals(3, entry!!.identityIndex)
        assertEquals(5, entry.keyIndex)
    }

    @Test
    fun reconstructionSkipsHealthyRows() = runTest {
        // Identifier recorded AND the blob still decrypts: nothing to repair,
        // so a restart must not fabricate pending state.
        handler = newHandler(FakeDeriver())
        val identityId = ByteArray(32) { 23 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 14 }
        upsertIdentityKey(pubkey, identityId)

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> true },
        )
        assertTrue(restarted.pendingIdentityKeys.value.isEmpty())
    }

    @Test
    fun repairedRowUpdatePreventsReseeding() = runTest {
        // A failed derive leaves a pending row; the repair path later records
        // the identifier on the Room row (and the blob decrypts). The next
        // restart's reconstruction must NOT resurrect the repaired key.
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 24 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 16 }
        upsertIdentityKey(pubkey, identityId)

        val row = keyRow(identityId, 0)
        assertNull(row.privateKeyKeychainIdentifier)
        db.publicKeyDao().update(
            row.copy(privateKeyKeychainIdentifier = "privkey." + pubkey.toHex()),
        )

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> true },
        )
        assertTrue(restarted.pendingIdentityKeys.value.isEmpty())
    }

    /**
     * #4060 round-2 finding 3: a KeyPermanentlyInvalidatedException on a
     * LEGACY-alias-backed key is invisible to the cheap capability check —
     * the legacy aliases are read-only (no deletion boundary), so
     * `hasLegacyKeysKey()` / `isPrivateKeyDecryptable` stay true forever and
     * neither canSignWith nor the restart reconstruction ever notices. The
     * sign path's invalidation hook must write the durable signal (null the
     * Room identifier) and seed pendingIdentityKeys immediately, EVEN while
     * the cheap check still claims the key is usable.
     */
    @Test
    fun signingKeyInvalidationSeedsPendingDespiteAUsableCheapCheck() = runTest {
        handler = newHandler(FakeDeriver())
        val identityId = ByteArray(32) { 26 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 18 }
        upsertIdentityKey(pubkey, identityId) // healthy: identifier + breadcrumbs
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())

        // Legacy-alias KPIE: the cheap check KEEPS reporting usable (true).
        handler.recordSigningKeyInvalidated(pubkey.toHex(), isStoredPrivateKeyUsable = { _ -> true })

        // Durable: the Room identifier is nulled…
        val row = keyRow(identityId, 0)
        assertNull(row.privateKeyKeychainIdentifier)
        // …and the pending state seeds NOW, with the invalidation reason.
        val entry = handler.pendingWithData(pubkey.toHex())
        assertNotNull("invalidation must seed a pending entry", entry)
        assertEquals("signing key permanently invalidated", entry!!.reason)
        assertEquals(3, entry.identityIndex)
        assertEquals(5, entry.keyIndex)

        // And the SAME durable path re-seeds after a restart, still despite
        // the cheap check claiming usable.
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> true },
        )
        assertNotNull(restarted.pendingWithData(pubkey.toHex()))
    }

    @Test
    fun reconstructionNeverOverwritesALiveEntry() = runTest {
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 25 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 17 }
        upsertIdentityKey(pubkey, identityId)

        // The live entry (fresh reason/timestamp) must win over the
        // reconstructed placeholder.
        val liveReason = handler.pendingWithData(pubkey.toHex())!!.reason
        handler.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { _ -> false },
        )
        assertEquals(liveReason, handler.pendingWithData(pubkey.toHex())!!.reason)
    }

    // ── Durable, pubkey-verified repair (#4060 blockers 1 & 3) ─────────

    /**
     * Models the production [org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver]:
     * a persist-time derive fails (returns null → the key seeds as pending),
     * while a repair (`force`) derives the KEYPAIR and verifies the derived
     * PUBLIC key equals `publicKeyData` BEFORE storing — a wrong slot throws
     * [IdentityKeyDerivationMismatchException] without persisting anything.
     */
    private class VerifyingRepairDeriver : PrivateKeyDeriver {
        var lastForceCall: Triple<ByteArray, Int, Int>? = null
        var lastForceKeyType: Int? = null
        val storedFor = mutableSetOf<String>()

        override fun deriveAndStore(
            walletId: ByteArray,
            publicKeyData: ByteArray,
            identityIndex: Int,
            keyIndex: Int,
            keyType: Int,
            force: Boolean,
        ): DerivedKeyStoreResult? {
            if (!force) {
                // Persist-time failure → the key is recorded watch-only +
                // pending (breadcrumbs still land on the row).
                return null
            }
            lastForceCall = Triple(walletId, identityIndex, keyIndex)
            lastForceKeyType = keyType
            val derivedPublic = fakePubkeyFor(identityIndex, keyIndex)
            // BLOCKER 1: verify BEFORE persistence; wrong slot → no store.
            if (!derivedPublic.contentEquals(publicKeyData)) {
                throw org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException(
                    "derived pubkey for slot $identityIndex/$keyIndex does not match request",
                )
            }
            storedFor.add(publicKeyData.toHex())
            return DerivedKeyStoreResult("privkey." + publicKeyData.toHex(), wasNewlyCreated = true)
        }

        override fun deleteUnownedStored(
            pubkeyHexes: Collection<String>,
            excludingWalletId: ByteArray,
        ): Set<String> = emptySet()

        companion object {
            /** Deterministic stand-in for the Rust keypair public half. */
            fun fakePubkeyFor(identityIndex: Int, keyIndex: Int): ByteArray =
                ByteArray(33).also { it[0] = identityIndex.toByte(); it[1] = keyIndex.toByte() }
        }
    }

    /**
     * A repair that lands while a round is open must not be undone when the
     * round ends. The round staged a record for the key (its derive failed
     * again) before the repair stored the key and cleared the published map;
     * on commit that record would bring the repaired key back as pending,
     * while the row names the stored key. On rollback the record is
     * discarded with the round. Either way the published map ends as the
     * store does: the key is not pending.
     */
    @Test
    fun repairDuringAnOpenRoundStaysClearedWhenTheRoundCommits() = runTest {
        repairWhileARoundHoldsAFailedDerive(roundSucceeds = true)
    }

    @Test
    fun repairDuringAnOpenRoundStaysClearedWhenTheRoundRollsBack() = runTest {
        repairWhileARoundHoldsAFailedDerive(roundSucceeds = false)
    }

    private suspend fun repairWhileARoundHoldsAFailedDerive(roundSucceeds: Boolean) {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 63 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // the derive fails: watch-only + pending
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        ) // fails again: a record is staged with the open round
        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ -> true },
        )
        assertNull(handler.pendingWithData(pubkey.toHex()))

        handler.onChangesetEnd(walletId, success = roundSucceeds)

        assertNull(
            "the repaired key is pending again after the round (success=$roundSucceeds)",
            handler.pendingWithData(pubkey.toHex()),
        )
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey." + pubkey.toHex(), row!!.privateKeyKeychainIdentifier)
    }

    /**
     * (b) The verdict of a refused stored key survives a restart. An older
     * build left an entry for the key that holds another key's private key,
     * and the row names it. The upsert's derive gives no key, Rust refuses
     * the stored private key, and the key is pending; the row keeps naming
     * the ciphertext, which is kept. After a restart (a fresh handler and a
     * fresh WalletStorage over the same DataStore) the reconstruction must
     * find the key pending again, from its own row. Nothing is marked next to
     * the copy at persist time, so the signer still offers it until a sign
     * Rust refuses records the refusal on the rows and marks the copy.
     */
    @Test
    fun refusedStoredKeyIsPendingAgainAfterRestart() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 64 }
        val pubkey = ByteArray(33) { 65 }
        val pubkeyHex = pubkey.toHex()
        val wrongPrivateKey = ByteArray(32) { 0x44 }
        storage.storePrivateKey(pubkeyHex, wrongPrivateKey, ownerWalletId = walletId)
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex)) // fooled by shape + fingerprint

        // The row an older build committed: it names the stored entry.
        handler = newHandler(FakeDeriver(id = "privkey.$pubkeyHex"))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)

        handler = newHandler(storedCopyDeriver(storage, MATCH_REFUSED))
        upsertIdentityKey(pubkey, identityId)

        assertNotNull(handler.pendingWithData(pubkeyHex))
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey.$pubkeyHex", row!!.privateKeyKeychainIdentifier)
        assertTrue("the key's own row records the refusal", row.privateKeyRefused)
        assertFalse(row.privateKeyLeftUnchecked)
        assertTrue("the ciphertext is kept", storage.hasPrivateKey(pubkeyHex))

        // Restart.
        val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        assertNotNull(
            "the refused key must be pending repair after restart",
            restartAndReconstruct(restartedStorage).pendingWithData(pubkeyHex),
        )
        assertFalse("no marker at persist time", restartedStorage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
        assertTrue(restartedStorage.hasPrivateKey(pubkeyHex))
    }

    /**
     * A round that found a refusal and rolls back leaves nothing behind: no
     * marker next to the copy (none is written at persist time), no refusal
     * record on the row, and no pending entry. A round that commits records
     * the refusal on the row only.
     */
    @Test
    fun shouldLeaveNoMarkerWhenARoundThatFoundARefusalRollsBack() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, RoundTripKeystore())
        storage.deleteAll()
        val identityId = ByteArray(32) { -118 }
        val pubkey = ByteArray(33) { -117 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x6D }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$pubkeyHex"))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        handler = newHandler(storedCopyDeriver(storage, MATCH_REFUSED))

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = false)

        assertFalse("no marker", storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex, ECDSA_SECP256K1))
        assertFalse(keyRow(identityId, 0).privateKeyRefused)
        assertNull(handler.pendingWithData(pubkeyHex))

        upsertIdentityKey(pubkey, identityId)
        assertTrue("a committed round records the refusal on the row", keyRow(identityId, 0).privateKeyRefused)
        assertNotNull(handler.pendingWithData(pubkeyHex))
        assertFalse("and still no marker", storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
    }

    /**
     * A refusal at signing whose rows' flag fails in Room (here a trigger
     * refuses the update, as a full disk or a locked database would) writes
     * no marker: the key is still offered for signing, its row carries no
     * refusal and nothing is listed. Once Room takes the write, the next
     * refused sign records both.
     */
    @Test
    fun shouldLeaveNoMarkerWhenASignTimeRefusalCannotFlagItsRows() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, RoundTripKeystore())
        storage.deleteAll()
        val identityId = ByteArray(32) { -116 }
        val pubkey = ByteArray(33) { -115 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x6E }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$pubkeyHex"))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        db.openHelper.writableDatabase.execSQL(
            "CREATE TRIGGER refuse_flag BEFORE UPDATE OF privateKeyRefused ON public_keys " +
                "BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
        )

        val failure = runCatching { refuseAtSigning(storage, pubkeyHex, ECDSA_SECP256K1) }.exceptionOrNull()

        assertTrue("the Room failure propagates, got $failure", failure is SQLiteException)
        assertFalse("no marker", storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
        assertTrue("the key is still offered", storage.isPrivateKeyDecryptable(pubkeyHex, ECDSA_SECP256K1))
        assertFalse(keyRow(identityId, 0).privateKeyRefused)
        assertNull(handler.pendingWithData(pubkeyHex))

        db.openHelper.writableDatabase.execSQL("DROP TRIGGER refuse_flag")
        refuseAtSigning(storage, pubkeyHex, ECDSA_SECP256K1)
        assertTrue(storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
        assertTrue(keyRow(identityId, 0).privateKeyRefused)
        assertNotNull(handler.pendingWithData(pubkeyHex))
    }

    /**
     * (a) An update that cannot read the stored copy (a closed
     * authentication window; a locked device reads alike), or one Rust
     * cannot check, keeps the row's previous state. The row an older build
     * committed names the entry and nothing is pending; the upsert's derive
     * gives no key, and the copy cannot be read or checked. The identifier
     * stays as it was, no pending entry is added, and the same holds after a
     * restart.
     */
    @Test
    fun anUnreadableStoredCopyKeepsTheRowsPreviousState() = runTest {
        storedCopyKeepsTheRowsPreviousState(unreadable = true)
    }

    @Test
    fun anUncheckableStoredCopyKeepsTheRowsPreviousState() = runTest {
        storedCopyKeepsTheRowsPreviousState(unreadable = false)
    }

    private suspend fun storedCopyKeepsTheRowsPreviousState(unreadable: Boolean) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 67 }
        val pubkey = ByteArray(33) { 68 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x45 }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$pubkeyHex"))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())

        keystore.throwAuthOnDecrypt = unreadable
        handler = newHandler(storedCopyDeriver(storage, MATCH_CANNOT_CHECK))
        upsertIdentityKey(pubkey, identityId)

        assertNull(
            "no repair is asked for (unreadable=$unreadable)",
            handler.pendingWithData(pubkeyHex),
        )
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("the identifier is kept", "privkey.$pubkeyHex", row!!.privateKeyKeychainIdentifier)
        assertFalse(storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))

        val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        assertNull(
            "nor after a restart (unreadable=$unreadable)",
            restartAndReconstruct(restartedStorage).pendingWithData(pubkeyHex),
        )
        assertTrue(restartedStorage.isPrivateKeyDecryptable(pubkeyHex, ECDSA_SECP256K1))
    }

    /**
     * (c) A key already flagged stays flagged when a later update finds its
     * copy unreadable. Rust refused the stored copy (its row's refusal
     * record, a pending entry); the next update cannot read the copy, removes
     * no pending entry and keeps the record, and the key is still pending
     * after a restart.
     */
    @Test
    fun aRefusedKeyStaysFlaggedWhenALaterUpdateCannotReadItsCopy() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 73 }
        val pubkey = ByteArray(33) { 74 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x47 }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$pubkeyHex"))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        handler = newHandler(storedCopyDeriver(storage, MATCH_REFUSED))
        upsertIdentityKey(pubkey, identityId)
        val flagged = handler.pendingWithData(pubkeyHex)
        assertNotNull(flagged)

        keystore.throwAuthOnDecrypt = true
        upsertIdentityKey(pubkey, identityId)

        assertTrue(
            "the pending entry stays",
            handler.pendingWithData(pubkeyHex) === flagged,
        )
        assertTrue(
            "the refusal record stays",
            keyRow(identityId, 0).privateKeyRefused,
        )
        val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        assertNotNull(restartAndReconstruct(restartedStorage).pendingWithData(pubkeyHex))
    }

    /**
     * (c) The same for a key pending repair without a refusal: the slot
     * derived another key while nothing was stored for it. A copy stored
     * since, which a later update cannot read (or Rust cannot check), leaves
     * the pending entry in place, and the row keeps having no identifier.
     * The flag is durable: the update records nothing that would make the
     * restart reconstruction leave the key quiet, so a fresh handler asks for
     * the repair again, and so does the next one after another update that
     * cannot resolve the copy.
     */
    @Test
    fun aPendingKeyStaysPendingWhenALaterUpdateCannotReadItsCopy() = runTest {
        pendingKeyStaysPendingWhenALaterUpdateLeavesItsCopyUnresolved(unreadable = true)
    }

    @Test
    fun aPendingKeyStaysPendingWhenALaterUpdateCannotCheckItsCopy() = runTest {
        pendingKeyStaysPendingWhenALaterUpdateLeavesItsCopyUnresolved(unreadable = false)
    }

    private suspend fun pendingKeyStaysPendingWhenALaterUpdateLeavesItsCopyUnresolved(unreadable: Boolean) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 75 }
        val pubkey = ByteArray(33) { 76 }
        val pubkeyHex = pubkey.toHex()
        handler = newHandler(storedCopyDeriver(storage, MATCH_CANNOT_CHECK))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId) // nothing stored: the mismatch flags it
        val flagged = handler.pendingWithData(pubkeyHex)
        assertNotNull(flagged)

        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x48 }, ownerWalletId = walletId)
        keystore.throwAuthOnDecrypt = unreadable
        upsertIdentityKey(pubkey, identityId)

        assertTrue(
            "the pending entry stays (unreadable=$unreadable)",
            handler.pendingWithData(pubkeyHex) === flagged,
        )
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNull(row!!.privateKeyKeychainIdentifier)
        assertFalse(
            "no unchecked record for a key pending repair (unreadable=$unreadable)",
            row.privateKeyLeftUnchecked,
        )

        // Restart: the reconstruction asks for the repair again. The
        // restarted handler's next update cannot resolve the copy either, and
        // the key is pending after a second restart too.
        val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        handler = restartAndReconstruct(
            restartedStorage,
            deriver = storedCopyDeriver(restartedStorage, MATCH_CANNOT_CHECK),
        )
        assertNotNull(
            "pending after a restart (unreadable=$unreadable)",
            handler.pendingWithData(pubkeyHex),
        )
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkeyHex))
        val again = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        assertNotNull(
            "pending after a second restart (unreadable=$unreadable)",
            restartAndReconstruct(again).pendingWithData(pubkeyHex),
        )
        assertTrue("the stored copy is kept", again.hasPrivateKey(pubkeyHex))
    }

    /**
     * An upsert reads its own identity key's repair state, as the published
     * map holds it and as the open round staged it, and no other key's. A
     * failure an earlier upsert of the same round staged for the same key
     * counts before the round commits, so a copy that key's next upsert
     * leaves unchecked records nothing that would quiet it after a restart;
     * the published entry counts in the next round alike. Another key with
     * the same public key data (key 1, on the same identity here) has its own
     * state: nothing flagged it, so its copy left unchecked keeps it quiet,
     * before and after a restart.
     *
     * Replaces a test that encoded the hex-keyed lookup: there, key 1 counted
     * as pending because key 0 with the same data was.
     */
    @Test
    fun anUpsertReadsOnlyItsOwnKeysRepairStateAsTheRoundStagedIt() = runTest {
        handler = newHandler(ScriptedDeriver(DERIVE_FAILS, COPY_LEFT_UNCHECKED, COPY_LEFT_UNCHECKED, COPY_LEFT_UNCHECKED))
        val identityId = ByteArray(32) { 81 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 82 }
        fun upsertInOpenRound(keyId: Int) {
            handler.onPersistIdentityKeyUpsert(
                walletId, identityId, keyId, 0, 0, 0, false, false, 0,
                pubkey, ByteArray(20), true, walletId,
                true, 3, 5, 0, ByteArray(32), null,
            )
        }
        fun row(keyId: Int) = runBlocking { db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), keyId)!! }
        val key0 = PlatformWalletPersistenceHandler.IdentityKeyRef(walletId.toHex(), identityId.toBase58String(), 0, 0)

        handler.onChangesetBegin(walletId)
        upsertInOpenRound(keyId = 0) // the derive fails: a record is staged
        upsertInOpenRound(keyId = 0) // the same key: pending as staged
        upsertInOpenRound(keyId = 1) // the same data, another key: not pending
        assertTrue("nothing is published before the commit", handler.pendingIdentityKeys.value.isEmpty())
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(setOf(key0), handler.pendingIdentityKeys.value.keys)
        assertFalse("key 0 asks for a repair: no unchecked record", row(0).privateKeyLeftUnchecked)
        assertTrue("key 1 was left unchecked, its own record", row(1).privateKeyLeftUnchecked)

        // The next round reads key 0's published entry.
        upsertIdentityKey(pubkey, identityId)
        assertFalse(row(0).privateKeyLeftUnchecked)
        assertEquals(setOf(key0), handler.pendingIdentityKeys.value.keys)

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { _ -> true })
        assertEquals(
            "after a restart key 0 still asks for a repair and key 1 does not",
            setOf(key0),
            restarted.pendingIdentityKeys.value.keys,
        )
    }

    /**
     * The review's case (dashpay/platform#6572): two identities hold the same
     * 20 bytes, identity A as an `ECDSA_HASH160` key and identity B as an
     * `EDDSA_25519_HASH160` key, so they share one stored copy. Rust refuses
     * the copy as A's private key, and B's first upsert cannot read it (the
     * authentication window closed). A asks for a repair; B keeps its
     * previous state, none: no identifier, no repair request, and its own
     * record says its copy was left unchecked. After a restart (a fresh
     * handler and a fresh WalletStorage over the same stores) A is pending and
     * B is not, in whichever order the two upserts ran and whether or not they
     * ran in one round. Under the hex-keyed state B read A's repair request as
     * its own, recorded nothing, and came back pending after the restart.
     */
    @Test
    fun twoKeysWithTheSameDataKeepTheirOwnRepairStateWhenARunsFirst() = runTest {
        twoKeysWithTheSameDataKeepTheirOwnRepairState(bFirst = false, oneRound = false)
    }

    @Test
    fun twoKeysWithTheSameDataKeepTheirOwnRepairStateWhenBRunsFirst() = runTest {
        twoKeysWithTheSameDataKeepTheirOwnRepairState(bFirst = true, oneRound = false)
    }

    @Test
    fun twoKeysWithTheSameDataKeepTheirOwnRepairStateInOneRoundWhenARunsFirst() = runTest {
        twoKeysWithTheSameDataKeepTheirOwnRepairState(bFirst = false, oneRound = true)
    }

    @Test
    fun twoKeysWithTheSameDataKeepTheirOwnRepairStateInOneRoundWhenBRunsFirst() = runTest {
        twoKeysWithTheSameDataKeepTheirOwnRepairState(bFirst = true, oneRound = true)
    }

    private suspend fun twoKeysWithTheSameDataKeepTheirOwnRepairState(bFirst: Boolean, oneRound: Boolean) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityA = ByteArray(32) { 91 }
        val identityB = ByteArray(32) { 92 }
        val keyData = ByteArray(20) { 93 }
        val keyHex = keyData.toHex()
        // The shared stored copy holds a private key that is not A's.
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x5C }, ownerWalletId = walletId)
        handler = newHandler(storedCopyDeriver(storage, MATCH_REFUSED))
        seedIdentity(identityA)
        seedIdentity(identityB)
        val refA = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityA.toBase58String(), 1, ECDSA_HASH160,
        )
        val refB = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityB.toBase58String(), 2, EDDSA_25519_HASH160,
        )
        fun upsertA() {
            keystore.throwAuthOnDecrypt = false // Rust reads the copy and refuses it for A
            upsertTypedKey(identityA, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData, inOpenRound = oneRound)
        }
        fun upsertB() {
            keystore.throwAuthOnDecrypt = true // B's first upsert cannot read the copy
            upsertTypedKey(identityB, keyId = 2, keyType = EDDSA_25519_HASH160, keyData = keyData, inOpenRound = oneRound)
        }
        if (oneRound) handler.onChangesetBegin(walletId)
        if (bFirst) {
            upsertB()
            upsertA()
        } else {
            upsertA()
            upsertB()
        }
        if (oneRound) handler.onChangesetEnd(walletId, success = true)
        keystore.throwAuthOnDecrypt = false
        val case = "bFirst=$bFirst oneRound=$oneRound"

        assertEquals("only A asks for a repair ($case)", setOf(refA), handler.pendingIdentityKeys.value.keys)
        val rowA = db.publicKeyDao().getByIdentityAndKeyId(identityA.toBase58String(), 1)!!
        val rowB = db.publicKeyDao().getByIdentityAndKeyId(identityB.toBase58String(), 2)!!
        assertNull(rowA.privateKeyKeychainIdentifier)
        assertFalse(rowA.privateKeyLeftUnchecked)
        assertTrue("A's own record: Rust refused its copy ($case)", rowA.privateKeyRefused)
        assertNull("B is not reported usable ($case)", rowB.privateKeyKeychainIdentifier)
        assertTrue("B's own record: its copy was left unchecked ($case)", rowB.privateKeyLeftUnchecked)
        assertFalse("B's copy was not refused ($case)", rowB.privateKeyRefused)
        assertFalse("no marker at persist time ($case)", storage.isPrivateKeyRejected(keyHex, ECDSA_HASH160))
        assertFalse(storage.isPrivateKeyRejected(keyHex, EDDSA_25519_HASH160))

        val restarted = restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
        assertEquals(
            "after a restart A is pending and B is not ($case)",
            setOf(refA),
            restarted.pendingIdentityKeys.value.keys,
        )
        assertEquals(refA, restarted.pendingIdentityKeys.value.getValue(refA).ref)
    }

    /**
     * A repair names one identity key and acts on its record only. Two
     * identities hold the same data under different key types, and both
     * failed to derive (pending). Repairing A stores the copy, records it on
     * A's row and clears A's pending entry; B's entry stays, B's row still
     * names nothing, and after a restart B is still pending while A is not.
     */
    @Test
    fun aRepairClearsOnlyTheRepairedKeysRecord() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityA = ByteArray(32) { 94 }
        val identityB = ByteArray(32) { 95 }
        seedIdentity(identityA)
        seedIdentity(identityB)
        val keyData = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertTypedKey(identityA, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        upsertTypedKey(identityB, keyId = 2, keyType = EDDSA_25519_HASH160, keyData = keyData)
        val refA = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityA.toBase58String(), 1, ECDSA_HASH160,
        )
        val refB = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityB.toBase58String(), 2, EDDSA_25519_HASH160,
        )
        assertEquals(setOf(refA, refB), handler.pendingIdentityKeys.value.keys)

        val id = handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityA,
            keyId = 1,
            verifyRecoverable = { _, _ -> true },
        )

        assertEquals("privkey." + keyData.toHex(), id)
        assertEquals(setOf(refB), handler.pendingIdentityKeys.value.keys)
        assertEquals(
            id,
            db.publicKeyDao().getByIdentityAndKeyId(identityA.toBase58String(), 1)!!.privateKeyKeychainIdentifier,
        )
        assertNull(db.publicKeyDao().getByIdentityAndKeyId(identityB.toBase58String(), 2)!!.privateKeyKeychainIdentifier)

        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { _ -> true })
        assertEquals(setOf(refB), restarted.pendingIdentityKeys.value.keys)
    }

    /**
     * A round of many upserts does no per-upsert replay: an upsert asks its
     * key's staged state in O(1), applying no staged delta, and the commit
     * applies each staged delta once. With N upserts (failures and stored
     * keys, which stage a delta each, and copies left unchecked, which stage
     * none but ask their key's staged state), over a published map already
     * holding entries, the round applies no delta while open and exactly one
     * per staged delta at its commit, where replaying the earlier deltas for
     * each upsert took about N(N-1)/2.
     */
    @Test
    fun aRoundOfManyUpsertsAppliesEachStagedDeltaOnceAtItsCommit() = runTest {
        val n = 300
        val outcomes = (0 until n).map { i ->
            when (i % 3) {
                0 -> DERIVE_FAILS
                1 -> STORED
                else -> COPY_LEFT_UNCHECKED
            }
        }
        val identityId = ByteArray(32) { 96 }
        // Entries already published, from an earlier round.
        handler = newHandler(ScriptedDeriver(DERIVE_FAILS, DERIVE_FAILS, *outcomes.toTypedArray()))
        seedIdentity(identityId)
        handler.onChangesetBegin(walletId)
        for (keyId in 1000..1001) {
            upsertTypedKey(identityId, keyId, keyType = 0, keyData = ByteArray(33) { keyId.toByte() }, inOpenRound = true)
        }
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(2, handler.pendingIdentityKeys.value.size)

        val before = handler.pendingKeyDeltaApplicationsForTesting
        handler.onChangesetBegin(walletId)
        for (keyId in 0 until n) {
            upsertTypedKey(
                identityId, keyId, keyType = 0,
                keyData = ByteArray(33) { (keyId % 251).toByte() }.also { it[32] = (keyId / 251).toByte() },
                inOpenRound = true,
            )
        }
        assertEquals("no delta is applied while the round is open", before, handler.pendingKeyDeltaApplicationsForTesting)
        handler.onChangesetEnd(walletId, success = true)

        val staged = outcomes.count { it !== COPY_LEFT_UNCHECKED }
        assertEquals(
            "each staged delta once, at the commit",
            before + staged,
            handler.pendingKeyDeltaApplicationsForTesting,
        )
        assertEquals(2 + n / 3, handler.pendingIdentityKeys.value.size)
        val rows = db.publicKeyDao().getByIdentityId(identityId.toBase58String())
        assertEquals(n / 3, rows.count { it.privateKeyLeftUnchecked })
    }

    /**
     * (d) A key with no previous state whose stored copy cannot be read (an
     * app stored its private key before Rust persisted the key, and the
     * device was locked at the persist callback), or cannot be checked,
     * stays unresolved: its row gets no identifier and no repair is asked
     * for, before or after a restart. It is decided at the next update that
     * reads the copy.
     */
    @Test
    fun anUnreadableCopyOfANewKeyGetsNoIdentifierAndNoRepairPrompt() = runTest {
        newKeyWithAnUnresolvedCopy(unreadable = true)
    }

    @Test
    fun anUncheckableCopyOfANewKeyGetsNoIdentifierAndNoRepairPrompt() = runTest {
        newKeyWithAnUnresolvedCopy(unreadable = false)
    }

    private suspend fun newKeyWithAnUnresolvedCopy(unreadable: Boolean) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 77 }
        val pubkey = ByteArray(33) { 78 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x49 }, ownerWalletId = walletId)
        keystore.throwAuthOnDecrypt = unreadable
        handler = newHandler(storedCopyDeriver(storage, MATCH_CANNOT_CHECK))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)

        assertNull(handler.pendingWithData(pubkeyHex))
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNull("no identifier (unreadable=$unreadable)", row!!.privateKeyKeychainIdentifier)
        assertEquals("the slot is recorded", 3, row.derivationIdentityIndex)

        val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        assertNull(
            "no repair prompt after a restart (unreadable=$unreadable)",
            restartAndReconstruct(restartedStorage).pendingWithData(pubkeyHex),
        )

        // The next update that reads the copy decides: here Rust matches it.
        keystore.throwAuthOnDecrypt = false
        handler = newHandler(storedCopyDeriver(storage, MATCH_ACCEPTED))
        upsertIdentityKey(pubkey, identityId)
        val decided = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey.$pubkeyHex", decided!!.privateKeyKeychainIdentifier)
        assertNull(handler.pendingWithData(pubkeyHex))
    }

    /**
     * (e) A refusal at sign time flags a key the persist path left
     * unresolved. Until then no repair is asked for, even after a restart.
     * The signer decrypts the stored copy and Rust refuses to sign with it;
     * the refusal is recorded against the blob that was decrypted, and, kept,
     * handed to the handler for the key's own record (here through the same
     * WalletStorage and handler calls the signer and its PlatformWalletManager
     * wiring make, which the JVM can run without the native signer). From
     * then on the signer's probe refuses the key, it is pending now, and the
     * reconstruction after a restart asks for a repair. A refusal for a blob
     * replaced since is not recorded.
     */
    @Test
    fun aSignTimeRefusalFlagsAnUnresolvedKeyAcrossARestart() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 79 }
        val pubkey = ByteArray(33) { 80 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x4A }, ownerWalletId = walletId)
        keystore.throwAuthOnDecrypt = true
        handler = newHandler(storedCopyDeriver(storage, MATCH_CANNOT_CHECK))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        assertNull(handler.pendingWithData(pubkeyHex))
        keystore.throwAuthOnDecrypt = false
        suspend fun pendingAfterRestart(): Boolean {
            val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
            return restartAndReconstruct(restartedStorage).pendingWithData(pubkeyHex) != null
        }
        assertFalse("unresolved: no repair prompt yet", pendingAfterRestart())

        // The sign decrypts the stored copy, and Rust refuses to sign with it.
        refuseAtSigning(storage, pubkeyHex, ECDSA_SECP256K1)

        assertFalse(
            "KeystoreSigner.canSignWith's probe now refuses it",
            storage.isPrivateKeyDecryptable(pubkeyHex, ECDSA_SECP256K1),
        )
        assertNotNull("the refused key is pending now", handler.pendingWithData(pubkeyHex))
        val row = keyRow(identityId, 0)
        assertTrue(row.privateKeyRefused)
        assertFalse("a refusal supersedes the unchecked record", row.privateKeyLeftUnchecked)
        assertTrue("the refused key asks for a repair after a restart", pendingAfterRestart())

        // A sign whose blob was replaced before its refusal is recorded marks
        // nothing: the replacement is not the copy Rust refused.
        val stale = requireNotNull(storage.retrievePrivateKeyForSigning(pubkeyHex))
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x4B }, ownerWalletId = walletId)
        assertFalse(storage.recordSignTimeRefusal(pubkeyHex, ECDSA_SECP256K1, stale.storedBlob))
        assertFalse(storage.isPrivateKeyRejected(pubkeyHex, ECDSA_SECP256K1))
        assertTrue(storage.isPrivateKeyDecryptable(pubkeyHex, ECDSA_SECP256K1))
    }

    /**
     * A refusal at signing for another key type with the same data does not
     * make a key pending, now or after a restart. An EdDSA key and an
     * ECDSA_HASH160 key can hold the same 20 bytes and so share the stored
     * entry; Rust refusing it as the EdDSA key's private key says nothing
     * about the ECDSA_HASH160 key's, so only rows of the refused type record
     * it. A refusal for the row's own type does.
     */
    @Test
    fun aRefusalForAnotherKeyTypeDoesNotMakeTheKeyPendingAfterRestart() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 69 }
        val keyData = ByteArray(20) { 70 }
        val keyHex = keyData.toHex()
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x46 }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$keyHex"))
        seedIdentity(identityId)
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, ECDSA_HASH160.toByte(), false, false, 0,
            keyData, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
        suspend fun pendingAfterRestart(): Boolean {
            val restartedStorage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
            return restartAndReconstruct(restartedStorage).pendingWithData(keyHex) != null
        }
        suspend fun refused() = keyRow(identityId, 0).privateKeyRefused

        refuseAtSigning(storage, keyHex, EDDSA_25519_HASH160)
        assertFalse("a row of another type records nothing", refused())
        assertNull(handler.pendingWithData(keyHex))
        assertFalse(pendingAfterRestart())
        assertTrue(storage.isPrivateKeyDecryptable(keyHex, ECDSA_HASH160))
        assertFalse(storage.isPrivateKeyDecryptable(keyHex, EDDSA_25519_HASH160))

        refuseAtSigning(storage, keyHex, ECDSA_HASH160)
        assertTrue(refused())
        assertNotNull(handler.pendingWithData(keyHex))
        assertTrue(pendingAfterRestart())
    }

    /**
     * What a sign Rust refuses does, without the native signer:
     * `KeystoreSigner` decrypts the copy stored under [pubkeyHex] and hands
     * the refusal for [keyType] to [handler] as `PlatformWalletManager` wires
     * it, which records it against the blob the sign read and, kept, on the
     * keys' rows.
     */
    private suspend fun refuseAtSigning(
        storage: org.dashfoundation.dashsdk.security.WalletStorage,
        pubkeyHex: String,
        keyType: Int,
    ) {
        val signed = requireNotNull(storage.retrievePrivateKeyForSigning(pubkeyHex))
        signed.privateKey.fill(0)
        assertTrue(
            handler.recordSigningKeyRefused(pubkeyHex, keyType) { whileRecorded ->
                storage.recordSignTimeRefusal(pubkeyHex, keyType, signed.storedBlob, whileRecorded)
            },
        )
    }

    /**
     * A fresh handler over the same database, its pending repairs rebuilt as
     * `PlatformWalletManager.loadPersistedWallets` rebuilds them, with
     * [storage] (a fresh WalletStorage over the same DataStore) answering
     * through the same probe ([org.dashfoundation.dashsdk.security.WalletStorage.isStoredCopyDecryptable]),
     * and [deriver] as its deriver.
     */
    private suspend fun restartAndReconstruct(
        storage: org.dashfoundation.dashsdk.security.WalletStorage,
        deriver: PrivateKeyDeriver? = null,
    ): PlatformWalletPersistenceHandler {
        val restarted = newHandler(deriver)
        assertTrue(restarted.pendingIdentityKeys.value.isEmpty())
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { hex -> storage.isStoredCopyDecryptable(hex) },
        )
        return restarted
    }

    /**
     * The production deriver over [storage], for a key the wallet does not
     * derive at its slot (Rust's `NotFound`), Rust answering [verdict] for
     * the stored copy.
     */
    private fun storedCopyDeriver(
        storage: org.dashfoundation.dashsdk.security.WalletStorage,
        verdict: org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch,
    ) = org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver(
        Network.TESTNET, 7L, storage, slotDerivesAnotherKeyNative(verdict),
    )

    /**
     * The repair clears only failures recorded before it verified the stored
     * blob. A round open across the repair whose derive fails after the
     * verification (its Keystore key went bad meanwhile, say) stages a newer
     * verdict: when that round commits, the key is pending again. A failure
     * staged before the verification is still cleared on commit (see
     * [repairDuringAnOpenRoundStaysClearedWhenTheRoundCommits]).
     */
    @Test
    fun aFailureStagedAfterTheRepairVerifiedStaysPendingWhenItsRoundCommits() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { 71 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // the derive fails: watch-only + pending
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        handler.onChangesetBegin(walletId) // open across the repair
        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ ->
                // After the verification point: the open round's derive fails.
                handler.onPersistIdentityKeyUpsert(
                    walletId, identityId, 0, 0, 0, 0, false, false, 0,
                    pubkey, ByteArray(20), true, walletId,
                    true, 3, 5, 0, ByteArray(32), null,
                )
                true
            },
            persistDurableIdentifier = { _, _, storageIdentifier ->
                recordIdentifier(pubkey, storageIdentifier)
            },
        )
        assertNull(
            "the failure recorded before the verification is cleared",
            handler.pendingWithData(pubkey.toHex()),
        )

        handler.onChangesetEnd(walletId, success = true)

        assertNotNull(
            "the failure staged after the verification stands",
            handler.pendingWithData(pubkey.toHex()),
        )
    }

    /**
     * The same when the newer failure is already published before the
     * repair's clear runs: a round that stages it after the verification and
     * commits before the clear keeps the key pending. The newer record often
     * equals the older one (the same reason, recorded in the same
     * millisecond), and the state flow keeps the map it holds when the new
     * one is equal; the record's place in the staging order must still move
     * past the verification point.
     */
    @Test
    fun aFailurePublishedAfterTheRepairVerifiedSurvivesTheRepairsClear() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { 72 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // the derive fails: watch-only + pending
        val before = handler.pendingWithData(pubkey.toHex())
        assertNotNull(before)
        val recordedBefore = before!!.recordedAtSequence

        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ ->
                upsertIdentityKey(pubkey, identityId) // after the verification point: fails again, and commits
                true
            },
            persistDurableIdentifier = { _, _, storageIdentifier ->
                recordIdentifier(pubkey, storageIdentifier)
            },
        )

        val after = handler.pendingWithData(pubkey.toHex())
        assertNotNull("the failure published after the verification stands", after)
        assertTrue("it is the newer record", after!!.recordedAtSequence > recordedBefore)
    }

    /**
     * A failure recorded again with the same content as the entry already
     * published (the same reason in the same millisecond) moves that entry's
     * place in the staging order forward, though the state flow keeps the
     * map instance it holds: a repair verified in between does not clear it.
     */
    @Test
    fun anEqualFailureRecordedAfterTheRepairVerifiedSurvivesTheClear() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { 81 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId)
        val published = handler.pendingWithData(pubkey.toHex())!!
        val verifiedAt = published.recordedAtSequence

        // The same record again, staged and published after the point.
        handler.withCallbackExclusion {
            handler.recordPendingKeyForTesting(published.copy())
        }
        assertTrue(
            "the state flow kept the equal entry it holds",
            handler.pendingWithData(pubkey.toHex())!! === published,
        )
        handler.withCallbackExclusion { handler.markIdentityKeyRepaired(published.ref, verifiedAt) }

        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    /** Identity key type numbers (dpp's `KeyType`) the stored-key tests use. */
    private val ECDSA_SECP256K1 = 0
    private val ECDSA_HASH160 = 2
    private val EDDSA_25519_HASH160 = 4

    /** Rust's verdicts on a stored copy, for [storedCopyDeriver]. */
    private val MATCH_ACCEPTED = org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch.MATCHES
    private val MATCH_REFUSED = org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch.DOES_NOT_MATCH
    private val MATCH_CANNOT_CHECK = org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch.CANNOT_CHECK

    /** The production durable write of a repair: every row names [storageIdentifier]. */
    private suspend fun recordIdentifier(publicKeyData: ByteArray, storageIdentifier: String) {
        db.publicKeyDao().getByPublicKeyData(publicKeyData).forEach { row ->
            db.publicKeyDao().update(row.copy(privateKeyKeychainIdentifier = storageIdentifier))
        }
    }

    /**
     * Rust's two calls as the persist path meets them for a key the wallet
     * no longer derives at its slot: the checked derive answers `NotFound`,
     * and the stored-key match answers [verdict].
     */
    private fun slotDerivesAnotherKeyNative(
        verdict: org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch,
    ) = object : org.dashfoundation.dashsdk.security.IdentityKeyNative {
        override fun deriveIdentityKeyOfType(
            networkOrd: Int,
            walletId: ByteArray,
            resolverHandle: Long,
            keyType: Int,
            identityIndex: Int,
            keyIndex: Int,
            expectedPublicKeyData: ByteArray?,
        ): Array<ByteArray> = throw org.dashfoundation.dashsdk.ffi.DashSDKException(
            org.dashfoundation.dashsdk.ffi.DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND,
            "the key the wallet derives at the slot is not the expected key",
        )

        override fun identityPrivateKeyMatch(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            networkOrd: Int,
        ) = verdict
    }

    /**
     * A key upsert's alias counts as in flight from its callback until its
     * round ends (committed or rolled back), so a pending identity-key delete
     * for it is not settled in between.
     */
    @Test
    fun keyUpsertAliasIsInFlightUntilItsRoundEnds() = runTest {
        val identityId = ByteArray(32) { 33 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 34 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        assertTrue(pubkey.toHex() in handler.withCallbackExclusion { handler.aliasesStagedInOpenRounds() })

        handler.onChangesetEnd(walletId, success = true)
        assertTrue(handler.withCallbackExclusion { handler.aliasesStagedInOpenRounds() }.isEmpty())
    }

    /**
     * A removal Rust persists records the identity's key aliases (with its
     * wallet) before its round commits, and deletes the dependent rows the
     * identity cascade does not reach, in the same round.
     */
    @Test
    fun persistedIdentityRemovalRecordsItsKeysAndDeletesItsWholeFootprint() = runTest {
        val recorded = mutableListOf<PendingIdentityKeyDelete>()
        var removed: ByteArray? = null
        handler = PlatformWalletPersistenceHandler(
            db,
            Dispatchers.Unconfined,
            storedTransactionInputs = storedInputs,
            recordRemovedIdentityKeys = { id, keys ->
                removed = id
                recorded += keys
            },
        )
        val identityId = ByteArray(32) { 32 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(1, 1)
        upsertIdentityKey(pubkey, identityId)
        db.tokenDao().insertBalance(
            TokenBalanceEntity(
                tokenId = "token-x",
                identityId = identityId,
                balance = UInt64Value(1u),
                networkRaw = testnet,
            ),
        )

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityRemoval(walletId, identityId)
        handler.onChangesetEnd(walletId, success = true)

        assertNull(db.identityDao().getByIdentityId(identityId))
        assertTrue(db.tokenDao().getBalancesOrderedByAmount().isEmpty())
        assertEquals(listOf(pubkey.toHex()), recorded.map { it.aliasHex })
        assertEquals(walletId.toHex(), recorded.single().walletId!!.toHex())
        assertEquals(identityId.toHex(), removed?.toHex())
    }

    /**
     * An identity removal that runs while a repair derives (after the repair
     * read its slot) must not be undone by the repair's store: the repair sees
     * no row naming the key any more, deletes what it stored and fails.
     */
    @Test
    fun repairFinishingAfterItsIdentityWasRemovedDeletesTheKeyAndFails() = runTest {
        val identityId = ByteArray(32) { 31 }
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(4, 6)
        val deleted = mutableListOf<String>()
        val deriver = object : PrivateKeyDeriver {
            override fun deriveAndStore(
                walletId: ByteArray,
                publicKeyData: ByteArray,
                identityIndex: Int,
                keyIndex: Int,
                keyType: Int,
                force: Boolean,
            ): DerivedKeyStoreResult? {
                if (!force) return null
                // The removal lands between the slot read and the store.
                runBlocking { db.identityDao().deleteByIdentityId(identityId) }
                return DerivedKeyStoreResult("privkey." + publicKeyData.toHex(), wasNewlyCreated = true)
            }

            override fun deleteUnownedStored(
                pubkeyHexes: Collection<String>,
                excludingWalletId: ByteArray,
            ): Set<String> {
                deleted += pubkeyHexes
                return pubkeyHexes.toSet()
            }
        }
        handler = newHandler(deriver)
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)

        val error = runCatching {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ -> true },
            )
        }.exceptionOrNull()

        assertTrue(
            "the repair fails, got $error",
            error is DashSdkError.PlatformWallet.SigningKeyUnavailable,
        )
        assertEquals(listOf(pubkey.toHex()), deleted)
    }

    @Test
    fun repairWithCorrectBreadcrumbsDerivesVerifiesAndClearsPending() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 30 }
        seedIdentity(identityId)

        // upsertIdentityKey records breadcrumbs 3/5; the pubkey MUST be the
        // one those breadcrumbs derive, so the repair verification passes.
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId)
        assertNotNull("persist-time failure seeds pending", handler.pendingWithData(pubkey.toHex()))

        var probed = false
        val id = handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ -> probed = true; true },
        )

        assertEquals("privkey." + pubkey.toHex(), id)
        // Derived from the PERSISTED breadcrumbs (3/5), not any caller index.
        assertEquals(Triple(walletId.toHex(), 3, 5), deriver.lastForceCall!!.let {
            Triple(it.first.toHex(), it.second, it.third)
        })
        assertTrue("blob decrypt verified", probed)
        // Pending cleared and the row now carries the durable identifier.
        assertNull(handler.pendingWithData(pubkey.toHex()))
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertEquals("privkey." + pubkey.toHex(), row!!.privateKeyKeychainIdentifier)
    }

    @Test
    fun repairWithMismatchedBreadcrumbsIsRejectedAndLeavesPending() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 31 }
        seedIdentity(identityId)

        // The row's breadcrumbs (3/5) derive fakePubkeyFor(3,5), which is NOT
        // this pubkey — modelling wrong/corrupt breadcrumbs. The repair must
        // reject rather than persist a different, unusable key.
        val pubkey = ByteArray(33) { 77 }
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        var probed = false
        var thrown: Throwable? = null
        try {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ -> probed = true; true },
            )
        } catch (t: Throwable) {
            thrown = t
        }
        assertTrue(
            "wrong-slot repair must throw IdentityKeyDerivationMismatchException, got $thrown",
            thrown is org.dashfoundation.dashsdk.security.IdentityKeyDerivationMismatchException,
        )

        // Nothing persisted, blob never even probed, pending intact.
        assertFalse("verification must not run after a derive-mismatch", probed)
        assertTrue(deriver.storedFor.isEmpty())
        assertNotNull(
            "a rejected repair must NOT clear pending",
            handler.pendingWithData(pubkey.toHex()),
        )
        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 0)
        assertNull(row!!.privateKeyKeychainIdentifier)
    }

    @Test
    fun repairWithoutPersistedBreadcrumbsFailsAndLeavesPending() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 32 }
        seedIdentity(identityId)

        // A key persisted WITHOUT derivation breadcrumbs (derivationIndicesIsSome
        // = false) — the correct slot is unknown, so repair must fail closed.
        val pubkey = ByteArray(33) { 44 }
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            false, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
        var thrown: Throwable? = null
        try {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ -> true },
            )
        } catch (t: Throwable) {
            thrown = t
        }
        assertTrue(
            "repair without breadcrumbs must fail with SigningKeyUnavailable, got $thrown",
            thrown is DashSdkError.PlatformWallet.SigningKeyUnavailable,
        )
        assertNull(deriver.lastForceCall)
    }

    /** The repair derives by the key type of the key's row, read from Room. */
    @Test
    fun repairHandsTheDeriverTheRowsKeyType() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 34 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, /* ML_DSA_65_HASH256 */ 9, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ -> true },
        )

        assertEquals(9, deriver.lastForceKeyType)
    }

    /**
     * A row whose key type does not read back cannot be repaired: guessing a
     * type would derive by the wrong scheme. The repair fails before deriving
     * and leaves pending intact.
     */
    @Test
    fun repairOfARowWhoseKeyTypeDoesNotReadBackFailsAndLeavesPending() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 35 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId)
        db.publicKeyDao().getByPublicKeyData(pubkey).forEach { row ->
            db.publicKeyDao().update(row.copy(keyType = "not a key type"))
        }

        val thrown = runCatching {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ -> true },
            )
        }.exceptionOrNull()

        assertTrue(
            "expected SigningKeyUnavailable, got $thrown",
            thrown is DashSdkError.PlatformWallet.SigningKeyUnavailable,
        )
        assertNull(deriver.lastForceCall)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))
    }

    @Test
    fun repairWithFailedDurableWriteLeavesPendingIntact() = runTest {
        val deriver = VerifyingRepairDeriver()
        handler = newHandler(deriver)
        val identityId = ByteArray(32) { 33 }
        seedIdentity(identityId)

        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId)
        assertNotNull(handler.pendingWithData(pubkey.toHex()))

        // BLOCKER 3: derive + verify succeed, but the durable Room write fails.
        // Pending MUST stay so a restart and this session agree the repair is
        // still outstanding — a swallowed failure would resurrect it after
        // restart while the session believed it was done.
        var thrown: Throwable? = null
        try {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ -> true },
                persistDurableIdentifier = { _, _, _ -> throw java.io.IOException("durable write failed") },
            )
        } catch (t: Throwable) {
            thrown = t
        }
        assertTrue("durable-write failure must propagate, got $thrown", thrown is java.io.IOException)
        assertNotNull(
            "a failed durable write must NOT clear pending",
            handler.pendingWithData(pubkey.toHex()),
        )
    }

    // ── Repair and refusal records: column-scoped, per identity key ────

    /**
     * A key limits update that commits while the key is repaired (after the
     * repair read the row, before it records the repair) is kept: the
     * repair writes only its own columns. The row ends with the raised budget
     * and the later expiry, the repair's identifier, and both repair records
     * cleared, and the key is no longer pending.
     */
    @Test
    fun shouldKeepAUsageLimitsUpdateThatCommitsWhileTheKeyIsRepaired() = runTest {
        val identityId = ByteArray(32) { 105 }
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        val repairs = VerifyingRepairDeriver()
        var raiseLimitsDuringRepair = false
        val deriver = object : PrivateKeyDeriver {
            override fun deriveAndStore(
                walletId: ByteArray,
                publicKeyData: ByteArray,
                identityIndex: Int,
                keyIndex: Int,
                keyType: Int,
                force: Boolean,
            ): DerivedKeyStoreResult? {
                if (force && raiseLimitsDuringRepair) {
                    raiseLimitsDuringRepair = false
                    // The limits update commits while the repair derives.
                    upsertKeyWithLimits(identityId, pubkey, totalBudget = 9_000L, expiresAt = 8_000L)
                }
                return repairs.deriveAndStore(walletId, publicKeyData, identityIndex, keyIndex, keyType, force)
            }

            override fun deleteUnownedStored(
                pubkeyHexes: Collection<String>,
                excludingWalletId: ByteArray,
            ): Set<String> = emptySet()
        }
        handler = newHandler(deriver)
        seedIdentity(identityId)
        upsertKeyWithLimits(identityId, pubkey, totalBudget = 1_000L, expiresAt = 5_000L) // pending
        val ref = requireNotNull(handler.pendingWithData(pubkey.toHex())).ref
        // Both repair records set, so the repair is seen clearing each.
        db.publicKeyDao().update(
            keyRow(identityId, 0).copy(privateKeyLeftUnchecked = true, privateKeyRefused = true),
        )

        raiseLimitsDuringRepair = true
        val id = handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ -> true },
        )

        assertFalse("the limits update ran during the repair", raiseLimitsDuringRepair)
        assertEquals("privkey." + pubkey.toHex(), id)
        val row = keyRow(identityId, 0)
        assertEquals("the raised budget is kept", 9_000L, row.totalBudget)
        assertEquals("the later expiry is kept", 8_000L, row.expiresAt)
        assertEquals(id, row.privateKeyKeychainIdentifier)
        assertFalse(row.privateKeyLeftUnchecked)
        assertFalse(row.privateKeyRefused)
        assertFalse(ref in handler.pendingIdentityKeys.value)
    }

    /**
     * A repair whose key was replaced under the same key id while it was
     * repaired (another key type with the same data, or the same type with
     * other data) records nothing on the replacement and fails as key
     * unavailable. A replacement of the same type leaves the repaired key's
     * pending entry; one of another type took it with it when its write
     * committed (the repaired key is gone from the key id).
     */
    @Test
    fun shouldFailARepairWhoseKeyWasReplacedByAKeyOfAnotherTypeMeanwhile() = runTest {
        repairOfAKeyReplacedMeanwhile(otherType = true)
    }

    @Test
    fun shouldFailARepairWhoseKeyWasReplacedByAKeyWithOtherDataMeanwhile() = runTest {
        repairOfAKeyReplacedMeanwhile(otherType = false)
    }

    private suspend fun repairOfAKeyReplacedMeanwhile(otherType: Boolean) {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { if (otherType) 106 else 107 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // ECDSA_SECP256K1 key 0: the derive fails, pending
        val ref = requireNotNull(handler.pendingWithData(pubkey.toHex())).ref
        val replacementType = if (otherType) ECDSA_HASH160 else ECDSA_SECP256K1
        val replacementData = if (otherType) pubkey else ByteArray(33) { 108.toByte() }

        val thrown = runCatching {
            handler.repairIdentityKeyDurably(
                walletId = walletId,
                identityId = identityId,
                keyId = 0,
                verifyRecoverable = { _, _ ->
                    // Key 0 becomes another key after the repair stored and
                    // fenced the repaired one, before it records the repair.
                    upsertTypedKey(identityId, keyId = 0, keyType = replacementType, keyData = replacementData)
                    true
                },
            )
        }.exceptionOrNull()

        val case = "otherType=$otherType"
        assertTrue("expected SigningKeyUnavailable ($case), got $thrown", thrown is DashSdkError.PlatformWallet.SigningKeyUnavailable)
        assertEquals(
            "the repaired key's pending entry is left only while the key id holds its type ($case)",
            !otherType,
            ref in handler.pendingIdentityKeys.value,
        )
        val row = keyRow(identityId, 0)
        assertEquals(replacementType.toString(), row.keyType)
        assertTrue(replacementData.contentEquals(row.publicKeyData))
        assertNull("nothing is recorded on the replacement ($case)", row.privateKeyKeychainIdentifier)
    }

    /**
     * The review's case: an `ECDSA_HASH160` key X on identity A is refused at
     * signing. The shared stored copy under the same 20 bytes is then
     * rewritten by a verified upsert of an `EDDSA_25519_HASH160` key of
     * identity B, which clears WalletStorage's rejected marker. X's own row
     * still records the refusal, so after a restart (a fresh handler and a
     * fresh WalletStorage over the same stores) X is pending and B is not.
     */
    @Test
    fun shouldKeepASigningRefusalAfterAnotherKeysVerifiedUpsertRewritesTheSharedCopy() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityA = ByteArray(32) { 109 }
        val identityB = ByteArray(32) { 110 }
        val keyData = ByteArray(20) { 111 }
        val keyHex = keyData.toHex()
        // The shared copy holds a private key that is not X's; an older build
        // recorded it on X's row.
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x62 }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$keyHex"))
        seedIdentity(identityA)
        seedIdentity(identityB)
        upsertTypedKey(identityA, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        val refX = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityA.toBase58String(), 1, ECDSA_HASH160,
        )
        val refB = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityB.toBase58String(), 2, EDDSA_25519_HASH160,
        )
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())

        refuseAtSigning(storage, keyHex, ECDSA_HASH160)
        assertEquals(setOf(refX), handler.pendingIdentityKeys.value.keys)
        assertTrue(storage.isPrivateKeyRejected(keyHex, ECDSA_HASH160))

        // B's key with the same 20 bytes: Rust derives it, and its private key
        // is stored over the shared copy.
        handler = newHandler(verifiedStoreDeriver(storage, ByteArray(32) { 0x63 }))
        upsertTypedKey(identityB, keyId = 2, keyType = EDDSA_25519_HASH160, keyData = keyData)
        assertFalse(
            "the rewrite cleared the copy's rejected marker",
            storage.isPrivateKeyRejected(keyHex, ECDSA_HASH160),
        )
        val rowX = keyRow(identityA, 1)
        val rowB = keyRow(identityB, 2)
        assertTrue("X's own record still says Rust refused its copy", rowX.privateKeyRefused)
        assertFalse(rowB.privateKeyRefused)
        assertEquals("privkey.$keyHex", rowB.privateKeyKeychainIdentifier)

        val restarted = restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
        assertEquals(
            "after a restart X is pending and B is not",
            setOf(refX),
            restarted.pendingIdentityKeys.value.keys,
        )
        assertFalse(refB in restarted.pendingIdentityKeys.value)
    }

    /**
     * A key refused at signing stays refused through an upsert that cannot
     * read its copy (the authentication window closed): no verdict, so its
     * own record stays, and so does its pending entry, before and after a
     * restart. The next upsert that reads the copy and finds it is the key's
     * (Rust matches it) clears the record, on that key's row: it is usable
     * again, and no repair is asked for after a restart.
     */
    @Test
    fun shouldKeepARefusalThroughAnUnreadableUpsertAndClearItOnAVerifiedOne() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 112 }
        val keyData = ByteArray(20) { 113 }
        val keyHex = keyData.toHex()
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x64 }, ownerWalletId = walletId)
        // The slot derives another key, and Rust matches the stored copy:
        // usable as an imported key.
        handler = newHandler(storedCopyDeriver(storage, MATCH_ACCEPTED))
        seedIdentity(identityId)
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        assertEquals("privkey.$keyHex", keyRow(identityId, 1).privateKeyKeychainIdentifier)
        assertNull(handler.pendingWithData(keyHex))

        refuseAtSigning(storage, keyHex, ECDSA_HASH160)
        val flagged = handler.pendingWithData(keyHex)
        assertNotNull(flagged)

        keystore.throwAuthOnDecrypt = true
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        keystore.throwAuthOnDecrypt = false
        val kept = keyRow(identityId, 1)
        assertTrue("an unreadable upsert keeps the refusal", kept.privateKeyRefused)
        assertFalse(kept.privateKeyLeftUnchecked)
        assertTrue("the pending entry stays", handler.pendingWithData(keyHex) === flagged)
        assertNotNull(
            "pending after a restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(keyHex),
        )

        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        val verified = keyRow(identityId, 1)
        assertFalse("Rust verified the copy for this key", verified.privateKeyRefused)
        assertEquals("privkey.$keyHex", verified.privateKeyKeychainIdentifier)
        assertNull(handler.pendingWithData(keyHex))
        assertNull(
            "no repair is asked for after a restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(keyHex),
        )
    }

    /**
     * A key whose copy Rust refused at persist time asks for a repair after a
     * restart; the repair clears the refusal on its row, and the next restart
     * asks for none.
     */
    @Test
    fun shouldClearARefusalWhenTheKeyIsRepaired() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { 114 }
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x65 }, ownerWalletId = walletId)
        handler = newHandler(storedCopyDeriver(storage, MATCH_REFUSED))
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)
        assertTrue(keyRow(identityId, 0).privateKeyRefused)

        handler = restartAndReconstruct(
            org.dashfoundation.dashsdk.security.WalletStorage(context, keystore),
            deriver = VerifyingRepairDeriver(),
        )
        assertNotNull("pending after a restart", handler.pendingWithData(pubkeyHex))

        val id = handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ -> true },
        )

        val repaired = keyRow(identityId, 0)
        assertFalse("the repair clears the refusal", repaired.privateKeyRefused)
        assertEquals(id, repaired.privateKeyKeychainIdentifier)
        assertNull(handler.pendingWithData(pubkeyHex))
        assertNull(
            "no repair is asked for after the next restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(pubkeyHex),
        )
    }

    /**
     * A permanent invalidation of the stored copy at sign time drops the
     * row's identifier and leaves its refusal record as it is: the key stays
     * refused, and pending after a restart.
     */
    @Test
    fun shouldKeepARefusedKeyRefusedWhenItsStoredCopyIsInvalidated() = runTest {
        handler = newHandler(FakeDeriver(id = "privkey.feed"))
        val identityId = ByteArray(32) { 115 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 116.toByte() }
        upsertIdentityKey(pubkey, identityId)
        handler.recordSigningKeyRefused(pubkey.toHex(), ECDSA_SECP256K1)
        assertTrue(keyRow(identityId, 0).privateKeyRefused)

        handler.recordSigningKeyInvalidated(pubkey.toHex(), isStoredPrivateKeyUsable = { true })

        val row = keyRow(identityId, 0)
        assertNull(row.privateKeyKeychainIdentifier)
        assertTrue("the refusal record is left", row.privateKeyRefused)
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
        assertNotNull(restarted.pendingWithData(pubkey.toHex()))
    }

    /**
     * A row that becomes another key under the same key id (another type
     * with the same data) starts without the refusal of the key it replaces:
     * Rust's verdict was on that key's type, not this one's.
     */
    @Test
    fun shouldStartAReplacingKeyWithoutTheRefusalOfTheKeyItReplaces() = runTest {
        handler = newHandler(ThrowingDeriver())
        val identityId = ByteArray(32) { 117 }
        seedIdentity(identityId)
        val keyData = ByteArray(20) { 118.toByte() }
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        handler.recordSigningKeyRefused(keyData.toHex(), ECDSA_HASH160)
        assertTrue(keyRow(identityId, 1).privateKeyRefused)

        upsertTypedKey(identityId, keyId = 1, keyType = EDDSA_25519_HASH160, keyData = keyData)

        val row = keyRow(identityId, 1)
        assertEquals(EDDSA_25519_HASH160.toString(), row.keyType)
        assertFalse(row.privateKeyRefused)
    }

    /**
     * A refusal at signing publishes a pending repair for the keys it
     * flagged and for no other: an unrelated key that needs a repair (its
     * derive failed in an earlier process, so it is not listed yet) is not
     * listed as "refused at signing", and a row of the refused key type and
     * data without derivation breadcrumbs is flagged but not listed, as the
     * restart reconstruction would not list it. A refusal that matches no
     * row lists nothing, and one its storage check does not keep (the copy
     * holds another blob now) records nothing.
     */
    @Test
    fun shouldPublishOnlyTheKeysARefusalAtSigningFlagged() = runTest {
        handler = newHandler(ScriptedDeriver(STORED, DERIVE_FAILS))
        val identityId = ByteArray(32) { 119 }
        val withoutBreadcrumbs = ByteArray(32) { 122 }
        seedIdentity(identityId)
        seedIdentity(withoutBreadcrumbs)
        val refusedData = ByteArray(20) { 120 }
        val missingData = ByteArray(20) { 121 }
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = refusedData)
        upsertTypedKey(identityId, keyId = 2, keyType = ECDSA_HASH160, keyData = missingData)
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, withoutBreadcrumbs, 3, 0, 0, ECDSA_HASH160.toByte(), false, false, 0,
            refusedData, ByteArray(20), true, walletId,
            false, 0, 0, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
        // A restart without the reconstruction: key 2 is not listed yet.
        handler = newHandler()

        assertTrue(handler.recordSigningKeyRefused(ByteArray(20) { 99 }.toHex(), ECDSA_HASH160))
        assertTrue("a refusal that matched no row lists nothing", handler.pendingIdentityKeys.value.isEmpty())

        assertTrue(handler.recordSigningKeyRefused(refusedData.toHex(), ECDSA_HASH160))
        val refused = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityId.toBase58String(), 1, ECDSA_HASH160,
        )
        assertEquals("only the refused key is listed", setOf(refused), handler.pendingIdentityKeys.value.keys)
        assertEquals(
            PlatformWalletPersistenceHandler.REASON_REFUSED_AT_SIGNING,
            handler.pendingIdentityKeys.value.getValue(refused).reason,
        )
        assertTrue("the row without breadcrumbs is flagged", keyRow(withoutBreadcrumbs, 3).privateKeyRefused)
        assertFalse(keyRow(identityId, 2).privateKeyRefused)

        assertFalse(handler.recordSigningKeyRefused(missingData.toHex(), ECDSA_HASH160) { false })
        assertFalse("a refusal its storage check did not keep records nothing", keyRow(identityId, 2).privateKeyRefused)
        assertEquals(setOf(refused), handler.pendingIdentityKeys.value.keys)
    }

    /**
     * The invalidation's rebuild labels the keys of the invalidated copy with
     * the invalidation, and an unrelated key it finds needing a repair with
     * the reconstruction's own reason.
     */
    @Test
    fun shouldLabelOnlyTheInvalidatedCopysKeysWithTheInvalidation() = runTest {
        handler = newHandler(ScriptedDeriver(STORED, DERIVE_FAILS))
        val identityId = ByteArray(32) { 123 }
        seedIdentity(identityId)
        val invalidated = ByteArray(33) { 124 }
        val missing = ByteArray(33) { 125 }
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_SECP256K1, keyData = invalidated)
        upsertTypedKey(identityId, keyId = 2, keyType = ECDSA_SECP256K1, keyData = missing)
        handler = newHandler()

        handler.recordSigningKeyInvalidated(invalidated.toHex(), isStoredPrivateKeyUsable = { true })

        assertEquals(
            PlatformWalletPersistenceHandler.REASON_INVALIDATED_AT_SIGNING,
            handler.pendingWithData(invalidated.toHex())?.reason,
        )
        assertEquals(
            PlatformWalletPersistenceHandler.REASON_RECONSTRUCTED,
            handler.pendingWithData(missing.toHex())?.reason,
        )
    }

    /**
     * A refusal's publication reads the rows it flagged as they are when it
     * publishes. Here the refusal is recorded on the key's row; then a
     * persist round verifies a private key for the key, which clears the
     * row's record and publishes its clear; then the refusal is published.
     * The key is not listed, now or after a restart.
     */
    @Test
    fun shouldNotListAKeyWhoseRefusalAVerifiedUpsertClearedBeforeItsPublication() = runTest {
        handler = newHandler(ScriptedDeriver(STORED, STORED))
        val identityId = ByteArray(32) { 126 }
        seedIdentity(identityId)
        val keyData = ByteArray(20) { 127 }
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        val refusal = requireNotNull(handler.flagKeysRefusedAtSigning(keyData.toHex(), ECDSA_HASH160) { true })
        assertTrue(keyRow(identityId, 1).privateKeyRefused)

        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        assertFalse("the verified upsert cleared the record", keyRow(identityId, 1).privateKeyRefused)

        handler.publishKeysRefusedAtSigning(refusal)

        assertTrue("not listed again", handler.pendingIdentityKeys.value.isEmpty())
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
        assertTrue(restarted.pendingIdentityKeys.value.isEmpty())
    }

    /**
     * The same while the verified upsert's round is still open when the
     * refusal is published: the row still carries the refusal, so the key is
     * listed, and the round's commit clears both the record and the entry.
     */
    @Test
    fun shouldConvergeWhenARefusalIsPublishedWhileAVerifiedUpsertsRoundIsOpen() = runTest {
        handler = newHandler(ScriptedDeriver(STORED, STORED))
        val identityId = ByteArray(32) { -128 }
        seedIdentity(identityId)
        val keyData = ByteArray(20) { -127 }
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        val refusal = requireNotNull(handler.flagKeysRefusedAtSigning(keyData.toHex(), ECDSA_HASH160) { true })
        val ref = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityId.toBase58String(), 1, ECDSA_HASH160,
        )

        handler.onChangesetBegin(walletId)
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData, inOpenRound = true)
        handler.publishKeysRefusedAtSigning(refusal)
        assertEquals("the committed row still carries the refusal", setOf(ref), handler.pendingIdentityKeys.value.keys)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        assertFalse(keyRow(identityId, 1).privateKeyRefused)
    }

    /**
     * A repair supersedes a refusal recorded before it stored the repaired
     * copy, even when the refusal is published while the repair verifies the
     * copy, after its verification point: the refusal takes its place in the
     * staging order before its copy is checked, so the repair's clear, from
     * its later verification point, drops it. The key is not listed, now or
     * after a restart.
     */
    @Test
    fun shouldLetARepairClearARefusalPublishedWhileTheRepairVerifies() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { -126 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId)
        // A restart without the reconstruction: nothing is listed.
        handler = newHandler(VerifyingRepairDeriver())
        val refusal = requireNotNull(handler.flagKeysRefusedAtSigning(pubkey.toHex(), ECDSA_SECP256K1) { true })

        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ ->
                handler.publishKeysRefusedAtSigning(refusal)
                assertNotNull("listed while the repair verifies", handler.pendingWithData(pubkey.toHex()))
                true
            },
            persistDurableIdentifier = { ref, publicKeyData, storageIdentifier ->
                db.publicKeyDao().recordRepairedPrivateKey(
                    identityId = ref.identityIdBase58,
                    keyId = ref.keyId,
                    keyType = ref.keyType.toString(),
                    publicKeyData = publicKeyData,
                    walletId = walletId,
                    storageIdentifier = storageIdentifier,
                )
            },
        )

        assertNull(handler.pendingWithData(pubkey.toHex()))
        assertFalse(keyRow(identityId, 0).privateKeyRefused)
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
        assertNull(restarted.pendingWithData(pubkey.toHex()))
    }

    /**
     * The keys' own record of a refusal at signing is written while
     * WalletStorage still holds its private-key lock from recording the
     * refusal next to the copy, so no new copy of the key (a repair's store,
     * a host's write) lands between the check that the copy is the refused
     * one and the rows' flag: a store started meanwhile waits for the flag,
     * and a repair that stores a verified copy writes its own row after it.
     */
    @Test
    fun shouldStoreNoNewCopyOfAKeyWhileItsRefusalIsRecordedOnItsRows() = runBlocking<Unit> {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, RoundTripKeystore())
        storage.deleteAll()
        val identityId = ByteArray(32) { -120 }
        val keyData = ByteArray(20) { -119 }
        val keyHex = keyData.toHex()
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x6B }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$keyHex"))
        seedIdentity(identityId)
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        val signed = requireNotNull(storage.retrievePrivateKeyForSigning(keyHex))
        signed.privateKey.fill(0)
        val newCopyStored = CompletableDeferred<Unit>()
        var storedBeforeTheFlag: Boolean? = null

        handler.recordSigningKeyRefused(keyHex, ECDSA_HASH160) { whileRecorded ->
            storage.recordSignTimeRefusal(keyHex, ECDSA_HASH160, signed.storedBlob) {
                CoroutineScope(Dispatchers.IO).launch {
                    storage.storePrivateKey(keyHex, ByteArray(32) { 0x6C }, ownerWalletId = walletId)
                    newCopyStored.complete(Unit)
                }
                withContext(Dispatchers.IO) { Thread.sleep(200) }
                storedBeforeTheFlag = newCopyStored.isCompleted
                whileRecorded()
            }
        }

        withTimeout(5_000) { newCopyStored.await() }
        assertEquals("the new copy waited for the flag", false, storedBeforeTheFlag)
        assertTrue(keyRow(identityId, 1).privateKeyRefused)
    }

    /**
     * Rust signing with a key's own stored copy ends the key's refusal. A
     * key refused at signing keeps its refusal through a host's write of a
     * new private key, which Rust has not checked: still listed, and listed
     * after a restart. Once Rust signs with that copy, the key's row no
     * longer carries the refusal and names the copy, its entry is cleared,
     * and a restart lists nothing.
     */
    @Test
    fun shouldClearARefusalWhenRustSignsWithTheKeysOwnStoredCopy() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityId = ByteArray(32) { -125 }
        val keyData = ByteArray(20) { -124 }
        val keyHex = keyData.toHex()
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x66 }, ownerWalletId = walletId)
        // The persist path left the copy unchecked: the row names no copy.
        handler = newHandler(ScriptedDeriver(COPY_LEFT_UNCHECKED))
        seedIdentity(identityId)
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        refuseAtSigning(storage, keyHex, ECDSA_HASH160)
        assertNotNull(handler.pendingWithData(keyHex))

        storage.storePrivateKey(keyHex, ByteArray(32) { 0x67 }, ownerWalletId = walletId)
        assertTrue("an unchecked write ends no refusal", keyRow(identityId, 1).privateKeyRefused)
        assertNotNull(handler.pendingWithData(keyHex))
        assertNotNull(
            "listed after a restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(keyHex),
        )

        val signed = requireNotNull(storage.retrievePrivateKeyForSigning(keyHex))
        signed.privateKey.fill(0)
        handler.recordSigningKeyAccepted(keyHex, ECDSA_HASH160) {
            storage.holdsStoredBlob(keyHex, signed.storedBlob)
        }

        val row = keyRow(identityId, 1)
        assertFalse(row.privateKeyRefused)
        assertEquals("the row names the copy Rust verified", "privkey.$keyHex", row.privateKeyKeychainIdentifier)
        assertNull(handler.pendingWithData(keyHex))
        assertNull(
            "nothing is listed after a restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(keyHex),
        )
    }

    /**
     * A signature ends only the refusal of the key type Rust signed as, and
     * only for the copy that signed. An `ECDSA_HASH160` key and an
     * `EDDSA_25519_HASH160` key share 20 bytes and one stored copy, and both
     * were refused at signing. A signature with a copy that was rewritten
     * since ends nothing; one as the EdDSA key with the current copy ends the
     * EdDSA key's refusal and leaves the other's, now and after a restart.
     */
    @Test
    fun shouldEndOnlyTheRefusalOfTheKeyTypeRustSignedAsWithTheCopyThatSigned() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identityA = ByteArray(32) { -123 }
        val identityB = ByteArray(32) { -122 }
        val keyData = ByteArray(20) { -121 }
        val keyHex = keyData.toHex()
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x68 }, ownerWalletId = walletId)
        handler = newHandler(FakeDeriver(id = "privkey.$keyHex"))
        seedIdentity(identityA)
        seedIdentity(identityB)
        upsertTypedKey(identityA, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        upsertTypedKey(identityB, keyId = 2, keyType = EDDSA_25519_HASH160, keyData = keyData)
        refuseAtSigning(storage, keyHex, ECDSA_HASH160)
        refuseAtSigning(storage, keyHex, EDDSA_25519_HASH160)
        val refA = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityA.toBase58String(), 1, ECDSA_HASH160,
        )
        val refB = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityB.toBase58String(), 2, EDDSA_25519_HASH160,
        )
        assertEquals(setOf(refA, refB), handler.pendingIdentityKeys.value.keys)

        storage.storePrivateKey(keyHex, ByteArray(32) { 0x69 }, ownerWalletId = walletId)
        val stale = requireNotNull(storage.retrievePrivateKeyForSigning(keyHex))
        stale.privateKey.fill(0)
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x6A }, ownerWalletId = walletId)
        handler.recordSigningKeyAccepted(keyHex, EDDSA_25519_HASH160) {
            storage.holdsStoredBlob(keyHex, stale.storedBlob)
        }
        assertTrue("a copy rewritten since the signature ends nothing", keyRow(identityB, 2).privateKeyRefused)

        val current = requireNotNull(storage.retrievePrivateKeyForSigning(keyHex))
        current.privateKey.fill(0)
        handler.recordSigningKeyAccepted(keyHex, EDDSA_25519_HASH160) {
            storage.holdsStoredBlob(keyHex, current.storedBlob)
        }

        assertFalse(keyRow(identityB, 2).privateKeyRefused)
        assertTrue("the other key type keeps its refusal", keyRow(identityA, 1).privateKeyRefused)
        assertEquals(setOf(refA), handler.pendingIdentityKeys.value.keys)
        assertEquals(
            setOf(refA),
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingIdentityKeys.value.keys,
        )
    }

    /** A deriver outcome storing the copy named after [publicKeyData], as the production deriver names it. */
    private fun storedAs(publicKeyData: ByteArray): () -> DerivedKeyStoreResult? = {
        DerivedKeyStoreResult("privkey." + publicKeyData.toHex(), wasNewlyCreated = false)
    }

    /** A deriver outcome: Rust refuses the copy stored for the key. */
    private val COPY_REFUSED: () -> DerivedKeyStoreResult? = {
        throw org.dashfoundation.dashsdk.security.IdentityKeyStoredEntryRefusedException("Rust refuses the stored copy")
    }

    /**
     * A signature with the copy every key of its type and data uses verifies
     * it for all of them. The same key is held by identities I1 and I2; an
     * invalidation of the copy drops both identifiers, so both are pending.
     * Repairing I1 writes I1's row only. A signature with the key's own,
     * still-current copy then records I2's row as verified (it names the copy
     * again) and clears its entry, though nothing refused it: nothing is
     * pending, now or after a restart.
     */
    @Test
    fun shouldClearEveryKeyOfTheTypeAndDataWhenRustSignsWithTheirCopy() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val identity1 = ByteArray(32) { -114 }
        val identity2 = ByteArray(32) { -113 }
        val pubkey = ByteArray(33) { -112 }
        val pubkeyHex = pubkey.toHex()
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x6F }, ownerWalletId = walletId)
        handler = newHandler(ScriptedDeriver(storedAs(pubkey), storedAs(pubkey), storedAs(pubkey)))
        seedIdentity(identity1)
        seedIdentity(identity2)
        upsertIdentityKey(pubkey, identity1)
        upsertIdentityKey(pubkey, identity2)
        handler.recordSigningKeyInvalidated(pubkeyHex, isStoredPrivateKeyUsable = { true })
        val ref2 = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identity2.toBase58String(), 0, ECDSA_SECP256K1,
        )
        assertEquals(2, handler.pendingIdentityKeys.value.size)

        handler.repairIdentityKeyDurably(walletId, identity1, 0, verifyRecoverable = { _, _ -> true })
        assertEquals(setOf(ref2), handler.pendingIdentityKeys.value.keys)
        assertNull(keyRow(identity2, 0).privateKeyKeychainIdentifier)

        val signed = requireNotNull(storage.retrievePrivateKeyForSigning(pubkeyHex))
        signed.privateKey.fill(0)
        handler.recordSigningKeyAccepted(pubkeyHex, ECDSA_SECP256K1) {
            storage.holdsStoredBlob(pubkeyHex, signed.storedBlob)
        }

        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        assertEquals("privkey.$pubkeyHex", keyRow(identity2, 0).privateKeyKeychainIdentifier)
        assertTrue(
            "nothing is pending after a restart",
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingIdentityKeys.value.isEmpty(),
        )
    }

    /**
     * A key whose identity another wallet also holds is named by its own
     * wallet, the one whose slot derives it. Wallet W1 persists the key; W2
     * persists the identity afterwards, so the identity's row names W2. A
     * failed derive in W1's round, a refusal at signing, and the restart all
     * name the key (W1, identity, key id, type): one entry, and its repair
     * through W1 writes the row and clears it.
     */
    @Test
    fun shouldNameAKeyByItsOwnWalletWhenAnotherWalletHoldsItsIdentity() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { -111 }
        val otherWallet = ByteArray(32) { 9 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // W1's round: the derive fails
        handler.onPersistWalletMetadata(otherWallet, testnet, ByteArray(32) { 10 }, 0)
        handler.onChangesetBegin(otherWallet)
        handler.onPersistIdentityUpsert(
            otherWallet, identityId, 1, 0, true, 0, 2, true, otherWallet,
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(otherWallet, success = true)
        assertEquals(
            "the identity's row names the wallet that persisted it last",
            otherWallet.toHex(),
            db.identityDao().getByIdentityId(identityId)?.walletId?.toHex(),
        )
        val ref = PlatformWalletPersistenceHandler.IdentityKeyRef(
            walletId.toHex(), identityId.toBase58String(), 0, ECDSA_SECP256K1,
        )
        assertEquals(setOf(ref), handler.pendingIdentityKeys.value.keys)

        assertTrue(handler.recordSigningKeyRefused(pubkey.toHex(), ECDSA_SECP256K1))
        assertEquals("a refusal names the same key", setOf(ref), handler.pendingIdentityKeys.value.keys)

        handler = newHandler(VerifyingRepairDeriver())
        handler.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
        assertEquals("so does the restart", setOf(ref), handler.pendingIdentityKeys.value.keys)

        handler.repairIdentityKeyDurably(walletId, identityId, 0, verifyRecoverable = { _, _ -> true })
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        val row = keyRow(identityId, 0)
        assertFalse(row.privateKeyRefused)
        assertEquals("privkey." + pubkey.toHex(), row.privateKeyKeychainIdentifier)
    }

    /**
     * A round's verdict on a key does not override a newer verdict written
     * straight to the key's row. Round R finds the key's copy refused and
     * stages the refusal; before R commits, a repair stores a good copy and
     * clears the row. R's commit leaves the repaired row as it is, and its
     * refusal is not listed, now or after a restart.
     */
    @Test
    fun shouldKeepARepairsClearWhenARoundThatRefusedTheKeyEarlierCommitsAfterIt() = runTest {
        val pubkey = ByteArray(33) { -110 }
        handler = newHandler(ScriptedDeriver(storedAs(pubkey), COPY_REFUSED, storedAs(pubkey)))
        val identityId = ByteArray(32) { -109 }
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.repairIdentityKeyDurably(walletId, identityId, 0, verifyRecoverable = { _, _ -> true })
        handler.onChangesetEnd(walletId, success = true)

        assertFalse("the repair's clear stands", keyRow(identityId, 0).privateKeyRefused)
        assertNull(handler.pendingWithData(pubkey.toHex()))
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
        assertNull(restarted.pendingWithData(pubkey.toHex()))
    }

    /**
     * The reverse: round R verifies a private key for the key and stages its
     * clear; before R commits, the copy is rewritten and Rust refuses it at
     * signing. R's commit leaves the row's refusal as it is, and the key stays
     * listed, now and after a restart.
     */
    @Test
    fun shouldKeepARefusalAtSigningWhenARoundThatVerifiedTheKeyEarlierCommitsAfterIt() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val keystore = RoundTripKeystore()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, keystore)
        storage.deleteAll()
        val pubkey = ByteArray(33) { -108 }
        val pubkeyHex = pubkey.toHex()
        handler = newHandler(ScriptedDeriver(storedAs(pubkey), storedAs(pubkey)))
        val identityId = ByteArray(32) { -107 }
        seedIdentity(identityId)
        upsertIdentityKey(pubkey, identityId)

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            pubkey, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        // The copy is rewritten (a host write), and Rust refuses it at signing.
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x70 }, ownerWalletId = walletId)
        refuseAtSigning(storage, pubkeyHex, ECDSA_SECP256K1)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue("the newer refusal stands", keyRow(identityId, 0).privateKeyRefused)
        assertNotNull(handler.pendingWithData(pubkeyHex))
        assertNotNull(
            restartAndReconstruct(org.dashfoundation.dashsdk.security.WalletStorage(context, keystore))
                .pendingWithData(pubkeyHex),
        )
    }

    /**
     * An entry rebuilt from a row is only a copy of the row, so a repair that
     * clears the key drops it, even when the rebuild ran between the repair's
     * verification and its write and read the row before the write.
     */
    @Test
    fun shouldNotReseedAKeyThatARepairClearsWhileAReconstructionRuns() = runTest {
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { -106 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        upsertIdentityKey(pubkey, identityId) // the derive fails
        handler = newHandler(VerifyingRepairDeriver()) // a restart, before its reconstruction

        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { _, _ ->
                handler.reconstructPendingIdentityKeysFromPersistence(isStoredPrivateKeyUsable = { true })
                assertNotNull("the rebuild read the row before the repair wrote it", handler.pendingWithData(pubkey.toHex()))
                true
            },
        )

        assertNull("the repair dropped the rebuilt entry", handler.pendingWithData(pubkey.toHex()))
    }

    /**
     * A key id that comes to hold a key of another type takes the replaced
     * key's pending entry with it, once the write commits.
     */
    @Test
    fun shouldClearTheReplacedKeysEntryWhenItsKeyIdHoldsAnotherKeyType() = runTest {
        val keyData = ByteArray(20) { -105 }
        handler = newHandler(ScriptedDeriver(DERIVE_FAILS, storedAs(keyData)))
        val identityId = ByteArray(32) { -104 }
        seedIdentity(identityId)
        upsertTypedKey(identityId, keyId = 1, keyType = ECDSA_HASH160, keyData = keyData)
        assertEquals(
            setOf(PlatformWalletPersistenceHandler.IdentityKeyRef(walletId.toHex(), identityId.toBase58String(), 1, ECDSA_HASH160)),
            handler.pendingIdentityKeys.value.keys,
        )

        upsertTypedKey(identityId, keyId = 1, keyType = EDDSA_25519_HASH160, keyData = keyData)

        assertTrue("the replaced key's entry is gone", handler.pendingIdentityKeys.value.isEmpty())
        assertEquals(EDDSA_25519_HASH160.toString(), keyRow(identityId, 1).keyType)
    }

    /**
     * A repair verifies the copy it stored for the repaired key's own type: a
     * refusal recorded at signing for another key type with the same data
     * does not fail it.
     */
    @Test
    fun shouldVerifyARepairedCopyForTheRepairedKeysTypeOnly() = runTest {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val storage = org.dashfoundation.dashsdk.security.WalletStorage(context, RoundTripKeystore())
        storage.deleteAll()
        handler = newHandler(VerifyingRepairDeriver())
        val identityId = ByteArray(32) { -103 }
        seedIdentity(identityId)
        val pubkey = VerifyingRepairDeriver.fakePubkeyFor(3, 5)
        val pubkeyHex = pubkey.toHex()
        upsertIdentityKey(pubkey, identityId) // the derive fails: pending
        storage.storePrivateKey(pubkeyHex, ByteArray(32) { 0x71 }, ownerWalletId = walletId)
        val read = requireNotNull(storage.retrievePrivateKeyForSigning(pubkeyHex))
        read.privateKey.fill(0)
        assertTrue(storage.recordSignTimeRefusal(pubkeyHex, EDDSA_25519_HASH160, read.storedBlob))
        var probedType: Int? = null

        handler.repairIdentityKeyDurably(
            walletId = walletId,
            identityId = identityId,
            keyId = 0,
            verifyRecoverable = { hex, keyType ->
                probedType = keyType
                storage.probeIdentityKeyRecoverability(hex, keyType)
            },
        )

        assertEquals(ECDSA_SECP256K1, probedType)
        assertNull(handler.pendingWithData(pubkeyHex))
    }

    /** Key [keyId] of [identityId]'s row; the test fails when there is none. */
    private suspend fun keyRow(identityId: ByteArray, keyId: Int): PublicKeyEntity =
        requireNotNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), keyId)) {
            "no row for key $keyId of identity ${identityId.toBase58String()}"
        }

    /**
     * Upsert key 0 of [identityId] (`ECDSA_SECP256K1`, slot 3/5) with
     * [keyData] and the usage limits [totalBudget] and [expiresAt], in a
     * round of its own: what a key limits update persists.
     */
    private fun upsertKeyWithLimits(identityId: ByteArray, keyData: ByteArray, totalBudget: Long, expiresAt: Long) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, 0, 0, 0, 0, false, false, 0,
            keyData, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
            totalBudgetIsSome = true,
            totalBudget = totalBudget,
            expiresAtIsSome = true,
            expiresAt = expiresAt,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    /**
     * The production deriver over [storage], for a key the wallet derives at
     * its slot: Rust's checked derive hands back [privateKey] (a copy, which
     * the deriver zeroes) with the expected data, and the deriver stores it.
     */
    private fun verifiedStoreDeriver(
        storage: org.dashfoundation.dashsdk.security.WalletStorage,
        privateKey: ByteArray,
    ) = org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver(
        Network.TESTNET,
        7L,
        storage,
        object : org.dashfoundation.dashsdk.security.IdentityKeyNative {
            override fun deriveIdentityKeyOfType(
                networkOrd: Int,
                walletId: ByteArray,
                resolverHandle: Long,
                keyType: Int,
                identityIndex: Int,
                keyIndex: Int,
                expectedPublicKeyData: ByteArray?,
            ): Array<ByteArray> = arrayOf(privateKey.copyOf(), expectedPublicKeyData?.copyOf() ?: ByteArray(0))

            override fun identityPrivateKeyMatch(
                keyType: Int,
                publicKey: ByteArray,
                privateKey: ByteArray,
                networkOrd: Int,
            ) = org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch.MATCHES
        },
    )

    // ── Shielded load round-trip ──────────────────────────────────────

    @Test
    fun shieldedNotePersistThenLoadRoundTrips() = runTest {
        val nullifier = ByteArray(32) { 20 }
        val cmx = ByteArray(32) { 21 }
        val noteData = ByteArray(115) { 22 }

        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedNote(
            walletId = walletId,
            noteWalletId = walletId,
            accountIndex = 0,
            position = 7,
            cmx = cmx,
            nullifier = nullifier,
            blockHeight = 50,
            isSpent = 0,
            value = 100_000,
            noteData = noteData,
        )
        handler.onChangesetEnd(walletId, success = true)

        val loaded = handler.onLoadShieldedNotes()
        assertEquals(1, loaded.size)
        val note = loaded[0]
        assertTrue(walletId.contentEquals(note.walletId))
        assertEquals(0, note.accountIndex)
        assertEquals(7L, note.position)
        assertTrue(cmx.contentEquals(note.cmx))
        assertTrue(nullifier.contentEquals(note.nullifier))
        assertEquals(100_000L, note.value)
        assertEquals(0.toByte(), note.isSpent)
        assertTrue(noteData.contentEquals(note.noteData))
    }

    @Test
    fun shouldNeverClearSpentWhenAShieldedNoteIsResaved() = runTest {
        val nullifier = ByteArray(32) { 23 }
        suspend fun saveNote(isSpent: Byte) {
            handler.onChangesetBegin(walletId)
            handler.onPersistShieldedNote(
                walletId = walletId,
                noteWalletId = walletId,
                accountIndex = 0,
                position = 8,
                cmx = ByteArray(32) { 24 },
                nullifier = nullifier,
                blockHeight = 51,
                isSpent = isSpent,
                value = 200_000,
                noteData = ByteArray(115) { 25 },
            )
            handler.onChangesetEnd(walletId, success = true)
        }

        saveNote(isSpent = 0)
        // A send's round marks the note spent.
        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedNullifierSpent(walletId, walletId, 0, nullifier)
        handler.onChangesetEnd(walletId, success = true)
        // A sync pass's later round re-saves it unspent.
        saveNote(isSpent = 0)

        assertTrue(db.shieldedDao().getNoteByNullifier(nullifier)!!.isSpent)
    }

    @Test
    fun shouldKeepAShieldedNoteSpentWhenItsReceiptArrivesAfterTheSpendRound() = runTest {
        // A send can confirm a note before the sync pass that found it has
        // stored it: the spend's round inserts it spent, then the pass's
        // receipt arrives unspent.
        val nullifier = ByteArray(32) { 29 }
        for (isSpent in listOf<Byte>(1, 0)) {
            handler.onChangesetBegin(walletId)
            handler.onPersistShieldedNote(
                walletId = walletId,
                noteWalletId = walletId,
                accountIndex = 0,
                position = 10,
                cmx = ByteArray(32) { 30 },
                nullifier = nullifier,
                blockHeight = 53,
                isSpent = isSpent,
                value = 400_000,
                noteData = ByteArray(115) { 31 },
            )
            handler.onChangesetEnd(walletId, success = true)
        }

        assertTrue(db.shieldedDao().getNoteByNullifier(nullifier)!!.isSpent)
    }

    @Test
    fun shouldStillMarkAnUnspentShieldedNoteSpentOnResave() = runTest {
        val nullifier = ByteArray(32) { 26 }
        suspend fun saveNote(isSpent: Byte) {
            handler.onChangesetBegin(walletId)
            handler.onPersistShieldedNote(
                walletId = walletId,
                noteWalletId = walletId,
                accountIndex = 0,
                position = 9,
                cmx = ByteArray(32) { 27 },
                nullifier = nullifier,
                blockHeight = 52,
                isSpent = isSpent,
                value = 300_000,
                noteData = ByteArray(115) { 28 },
            )
            handler.onChangesetEnd(walletId, success = true)
        }

        saveNote(isSpent = 0)
        assertFalse(db.shieldedDao().getNoteByNullifier(nullifier)!!.isSpent)
        saveNote(isSpent = 1)
        assertTrue(db.shieldedDao().getNoteByNullifier(nullifier)!!.isSpent)
    }

    @Test
    fun shouldStoreTheShieldedPositionRustHandsOverARewindIncluded() = runTest {
        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedSyncedIndex(walletId, walletId, 0, 100)
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(100L, db.shieldedDao().getSyncState(walletId, 0)!!.lastSyncedIndex)

        // A resync rewinds it: kept at 100, the next launch would skip the notes below it.
        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedSyncedIndex(walletId, walletId, 0, 0)
        handler.onChangesetEnd(walletId, success = true)

        assertEquals(0L, db.shieldedDao().getSyncState(walletId, 0)!!.lastSyncedIndex)
    }

    // ── Wallet-list load ──────────────────────────────────────────────

    @Test
    fun loadWalletListReturnsRestorableWallets() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 1_000_000)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        handler.onChangesetBegin(walletId)
        handler.onPersistSyncState(walletId, 700, 333, 600)
        handler.onChangesetEnd(walletId, success = true)

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        val entry = list[0]
        assertTrue(walletId.contentEquals(entry.walletId))
        assertEquals(testnet, entry.network)
        assertEquals(1, entry.accountSpecs.size)
        assertTrue(xpub.contentEquals(entry.accountSpecs[0].accountXpubBytes))
        assertEquals(700L, entry.platformSyncHeight)
        assertEquals(333L, entry.platformSyncTimestamp)
        assertEquals(600L, entry.platformLastKnownRecentBlock)
    }

    @Test
    fun loadWalletListSkipsWalletsWithoutXpubAccounts() = runTest {
        // Wallet exists but has no account carrying an xpub → not restorable.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        assertTrue(handler.onLoadWalletList().isEmpty())
    }

    @Test
    fun loadWalletListRoundTripsPlatformAddressBalancesWithHeightPin() = runTest {
        // SH-06 regression: the persisted platform-address balance +
        // its `as_of_height` pin MUST come back on the restore row, or a
        // credit at/below the trusted watermark is re-gated off (ADDR-09
        // double-count guard) and lost after every relaunch on Android.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )

        // Seed the platform-address row (the pool-emit path in
        // production), then land a BLAST balance + height pin on it.
        val hash = ByteArray(20) { 8 }
        db.platformAddressDao().upsert(
            PlatformAddressEntity(
                address = "dash1seed",
                addressType = 0,
                addressHash = hash,
                accountIndex = 2,
                addressIndex = 0,
                derivationPath = "m/9'/5'/17'/2'/0'/0",
                walletId = walletId,
            ),
        )
        handler.onChangesetBegin(walletId)
        handler.onPersistAddressBalance(
            walletId = walletId,
            addressType = 0,
            addressHash = hash,
            balance = 5_000_000,
            nonce = 1,
            accountIndex = 2,
            addressIndex = 0,
            asOfHeight = 380_987,
        )
        handler.onChangesetEnd(walletId, success = true)

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        val balances = list[0].platformAddressBalances
        assertEquals(1, balances.size)
        val restored = balances[0]
        assertEquals(0.toByte(), restored.addressType)
        assertTrue(hash.contentEquals(restored.addressHash))
        assertEquals(5_000_000L, restored.balance)
        assertEquals(1, restored.nonce)
        assertEquals(2, restored.accountIndex)
        assertEquals(0, restored.addressIndex)
        // The height pin must survive the round-trip unchanged.
        assertEquals(380_987L, restored.asOfHeight)
    }

    /**
     * The bridge emits a round's `transactions` before its `utxos_added`
     * (`rs-unified-sdk-jni/src/persistence.rs`, `persist_changeset_account`;
     * same order as Swift's `applyAccountChangeset`). A spend whose funding
     * output arrives in the SAME round therefore stages a pending row first
     * and must drain it when the TXO lands a few ops later: the coin ends
     * the round linked to its spender, spent per the spender's context, with
     * no pending row left behind. Separate-round drains are covered
     * elsewhere; this pins the one-round fold.
     */
    @Test
    fun aFundingOutputAndItsSpenderInOneRoundLeaveTheCoinLinkedAndSpent() = runTest {
        seedWalletWithAddress(walletId, "ySameRoundAddr")

        val fundingTxid = ByteArray(32) { 61 }
        val spendingTxid = ByteArray(32) { 62 }
        val outpoint = makeOutpoint(fundingTxid, 0)

        handler.onChangesetBegin(walletId)
        // The spender first — its input has no TXO yet, so this stages a
        // pending row keyed by the outpoint.
        recordTransaction(
            handler,
            walletId, spendingTxid, ByteArray(10) { 5 }, 2, 101, ByteArray(32) { 8 },
            1_700_000_200, 1, "Standard", 0, -60_000, 0, false, "", 1_700_000_100,
            outpoint, 1,
        )
        // Then the funding output, in the same round.
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 60_000, "ySameRoundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val txo = db.txoDao().getByOutpoint(outpoint)
        assertNotNull("the funding output materialised", txo)
        assertTrue("the in-block spender's claim drained onto the TXO", spendingTxid.contentEquals(txo!!.spendingTxid))
        assertEquals("vin index carried from the staged claim", 0, txo.spendingInputIndex)
        assertTrue("spent per the spender's in-block context", txo.isSpent)
        assertTrue(
            "the staged claim is consumed by the drain, not left behind",
            db.documentDao().getPendingInputsByOutpoint(outpoint).isEmpty(),
        )
        assertTrue(
            "and the coin is not handed back as spendable",
            handler.onLoadWalletList().single().utxos.none { it.prevTxid.contentEquals(fundingTxid) && it.vout == 0 },
        )
    }

    @Test
    fun shouldCarryTheCreatingTransactionsStoredContextOnARestoredCoin() = runTest {
        // A coin row can lag its own transaction's row: the transaction was
        // confirmed through a record that named none of its coins, so only
        // the transaction row was rewritten. The restore row carries the
        // transaction's stored context and height as-is; the Rust loader
        // decides what they mean for the coin.
        seedWalletWithAddress(walletId, "yLagAddr")
        val txid = ByteArray(32) { 31 }
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, txid, ByteArray(10) { 4 }, 0, 0, ByteArray(32),
            0, 0, "Standard", 0, 40_000, 0, false, "", 1_700_000_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, txid, 1, 40_000, "yLagAddr", ByteArray(25) { 6 },
            0, false, false, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val inMempool = handler.onLoadWalletList().single().utxos.single()
        assertEquals(0, inMempool.parentContext)
        assertEquals(0, inMempool.parentBlockHeight)

        // The block reaches the transaction row only.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, txid, ByteArray(10) { 4 }, 2, 500, ByteArray(32) { 7 },
            1_700_000_500, 0, "Standard", 0, 40_000, 0, false, "", 1_700_000_000,
            ByteArray(0), 0,
        )
        handler.onChangesetEnd(walletId, success = true)

        val lagging = handler.onLoadWalletList().single().utxos.single()
        assertFalse(lagging.isConfirmed)
        assertEquals(2, lagging.parentContext)
        assertEquals(500, lagging.parentBlockHeight)
    }

    @Test
    fun loadWalletListRestoresUnspentUtxosAndExcludesConfirmedSpends() = runTest {
        // CORE-06 regression: persisted unspent TXOs must come back on
        // the restore row (routed to their owning account through
        // core_addresses — Android txos carry no accountId FK), and a
        // TXO whose spend has confirmed must NOT rehydrate as spendable.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 21 }
        val spendingTxid = ByteArray(32) { 22 }
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0, // funding tx: no inputs of ours
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 60_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 1, 40_000, "yUtxoAddr", ByteArray(25) { 9 },
            100, false, true, true, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Spend vout 1 while the spending tx is still pre-block
        // (InstantSend): the linkage lands but `isSpent` must not flip,
        // and the row stays in the restore set (iOS semantics — the
        // post-restart classifier needs the TXO back).
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, spendingTxid, ByteArray(10) { 5 }, 1, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_100,
            makeOutpoint(fundingTxid, 1), 1, // spends fundingTxid:1
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 1, spendingTxid)
        handler.onChangesetEnd(walletId, success = true)
        val linked = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 1))
        assertNotNull(linked)
        assertFalse(linked!!.isSpent)
        assertEquals(2, handler.onLoadWalletList().single().utxos.size)

        // The spending tx confirms in-block: the tx-upsert reconcile
        // must flip `isSpent` (the flag would otherwise never converge
        // — the CORE-06 over-count hazard)…
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, spendingTxid, ByteArray(10) { 5 }, 2, 101, ByteArray(32) { 8 },
            1_700_000_200, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_100,
            makeOutpoint(fundingTxid, 1), 1, // spends fundingTxid:1
        )
        handler.onChangesetEnd(walletId, success = true)
        assertTrue(db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 1))!!.isSpent)

        // …and the restore set shrinks to the truly-unspent row, fully
        // round-tripped with its account routing tag.
        val restored = handler.onLoadWalletList().single().utxos.single()
        assertEquals(0.toByte(), restored.typeTag)
        assertEquals(0.toByte(), restored.standardTag)
        assertEquals(0, restored.accountIndex)
        assertTrue(fundingTxid.contentEquals(restored.prevTxid))
        assertEquals(0, restored.vout)
        assertEquals(60_000L, restored.valueDuffs)
        assertEquals(25, restored.scriptPubKey.size)
        assertEquals(100, restored.height)
        assertTrue(restored.isConfirmed)
        assertFalse(restored.isInstantLocked)
    }

    // ── Unconfirmed sends handed back at load ─────────────────────────

    /** A wallet with [coins] confirmed coins, the outputs of [sendFundingTxid]. */
    private suspend fun seedCoinsToSend(coins: Int) {
        seedWalletWithAddress(walletId, "ySendAddr")
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sendFundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        repeat(coins) { vout ->
            handler.onWalletChangesetUtxoAdded(
                walletId, sendFundingTxid, vout, 100_000, "ySendAddr", ByteArray(25) { 6 },
                100, false, true, false, false,
            )
        }
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))
    }

    private val sendFundingTxid = ByteArray(32) { 91 }

    /** Record a transaction that spends [coins], one outpoint after another, with one change output of the wallet. */
    private fun recordSend(
        txid: ByteArray,
        coins: ByteArray,
        firstSeen: Long,
        context: Int = 0,
        blockHeight: Int = 0,
        txData: ByteArray = txid.copyOf(20),
    ) {
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, txid, txData, context, blockHeight, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", firstSeen,
            coins, coins.size / 36,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, txid, 0, 60_000, "ySendAddr", ByteArray(25) { 6 },
            blockHeight, false, false, false, false,
        )
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))
    }

    /** The txids a relaunch hands back for replay, in order. */
    private fun replayedAfterRelaunch(): List<String> =
        newHandler().onLoadWalletList().single().unconfirmedOutgoingTxRecords.map { it.txid.toHex() }

    private fun unconfirmedSendLogLines(): List<String> =
        org.robolectric.shadows.ShadowLog.getLogs().map { it.msg }.filter { it.startsWith("load: unconfirmed sends") }

    @Test
    fun shouldHandBackTheSendsNoBlockHoldsOldestFirst() = runTest {
        seedCoinsToSend(coins = 4)
        val instantLocked = ByteArray(32) { 92 }
        val mempool = ByteArray(32) { 93 }
        recordSend(instantLocked, makeOutpoint(sendFundingTxid, 0), firstSeen = 1_700_000_200, context = 1)
        recordSend(mempool, makeOutpoint(sendFundingTxid, 1), firstSeen = 1_700_000_100)
        recordSend(
            ByteArray(32) { 94 }, makeOutpoint(sendFundingTxid, 2),
            firstSeen = 1_700_000_050, context = 2, blockHeight = 101,
        )
        // A stub row: the store never received the transaction's bytes.
        recordSend(
            ByteArray(32) { 95 }, makeOutpoint(sendFundingTxid, 3),
            firstSeen = 1_700_000_060, txData = ByteArray(0),
        )

        val restored = newHandler().onLoadWalletList().single()
        val records = restored.unconfirmedOutgoingTxRecords
        assertEquals(listOf(mempool.toHex(), instantLocked.toHex()), records.map { it.txid.toHex() })
        assertTrue(mempool.copyOf(20).contentEquals(records[0].txBytes))
        assertEquals(1_700_000_100L, records[0].firstSeen)
        // Rust recognises the spend only while the wallet still has the coin.
        assertTrue(restored.utxos.any { it.prevTxid.contentEquals(sendFundingTxid) && it.vout == 1 })
    }

    @Test
    fun shouldLeaveAnAssetLockFundingTransactionToItsOwnResume() = runTest {
        seedCoinsToSend(coins = 2)
        for ((vout, status) in listOf(0 to 1, 1 to 2)) { // Broadcast, InstantSendLocked
            val lockTxid = ByteArray(32) { (96 + vout).toByte() }
            recordSend(lockTxid, makeOutpoint(sendFundingTxid, vout), firstSeen = 1_700_000_100)
            handler.onChangesetBegin(walletId)
            handler.onPersistAssetLockUpsert(
                walletId = walletId,
                outPoint = makeOutpoint(lockTxid, 0),
                transactionBytes = lockTxid.copyOf(20),
                accountIndex = 0,
                fundingType = 0,
                identityIndex = vout,
                amountDuffs = 40_000,
                status = status.toByte(),
                proofBytes = null,
            )
            assertEquals(0, handler.onChangesetEnd(walletId, success = true))
        }

        assertEquals(emptyList<String>(), replayedAfterRelaunch())
    }

    @Test
    fun shouldHandOverWhoSpentTheCoinsOfAnUnconfirmedSend() = runTest {
        seedCoinsToSend(coins = 2)
        val otherWallet = ByteArray(32) { 9 }
        seedWalletWithAddress(otherWallet, "yOtherWalletAddr", xpubFill = 31)
        val otherWalletsCoin = makeOutpoint(ByteArray(32) { 96 }, 0)
        val lostCoin = makeOutpoint(sendFundingTxid, 0)
        val keptCoin = makeOutpoint(sendFundingTxid, 1)
        val loser = ByteArray(32) { 99 }
        val winner = ByteArray(32) { 98 }
        val foreignCoin = makeOutpoint(ByteArray(32) { 97 }, 0)
        recordSend(loser, lostCoin + keptCoin + foreignCoin + otherWalletsCoin, firstSeen = 1_700_000_100)
        db.txoDao().upsert(
            TxoEntity(
                outpoint = otherWalletsCoin, vout = 0, amount = 1, address = "yOtherWalletAddr",
                walletId = otherWallet, spendingTxid = loser,
            ),
        )
        // Paid from the coin an old build handed back at a restart.
        recordSend(winner, lostCoin, firstSeen = 1_700_000_200, context = 2, blockHeight = 101)

        val restored = newHandler().onLoadWalletList().single { it.walletId.contentEquals(walletId) }
        // Offered: Rust decides that it can never confirm.
        assertEquals(listOf(loser.toHex()), restored.unconfirmedOutgoingTxRecords.map { it.txid.toHex() })
        val rows = restored.unconfirmedInputCoins.associateBy { it.outpoint.toHex() }
        assertEquals(setOf(lostCoin.toHex(), keptCoin.toHex()), rows.keys)
        val lost = rows.getValue(lostCoin.toHex())
        assertEquals(winner.toHex(), lost.spendingTxid.toHex())
        assertEquals(2 to 101, lost.spenderContext to lost.spenderBlockHeight)
        val kept = rows.getValue(keptCoin.toHex())
        assertEquals(loser.toHex(), kept.spendingTxid.toHex())
        assertEquals(0 to 0, kept.spenderContext to kept.spenderBlockHeight)
    }

    /** A sweep stamps every coin of the loser that did not come free, also one the winner did not spend. */
    @Test
    fun shouldNotNameTheWinnerOfASweepForACoinThatASurvivingSendClaims() = runTest {
        seedCoinsToSend(coins = 3)
        val (takenCoin, sharedCoin, ownCoin) = List(3) { makeOutpoint(sendFundingTxid, it) }
        val loser = ByteArray(32) { 99 }
        val winner = ByteArray(32) { 98 }
        val survivor = ByteArray(32) { 92 }
        recordSend(loser, takenCoin + sharedCoin, firstSeen = 1_700_000_100)
        recordSend(survivor, sharedCoin + ownCoin, firstSeen = 1_700_000_200)
        recordSend(winner, takenCoin, firstSeen = 1_700_000_300, context = 2, blockHeight = 101)
        sweepRound(walletId, listOf(loser), winner, released = emptyList(), winnerMinedHeight = 101)
        assertEquals(winner.toHex(), db.txoDao().getByOutpoint(sharedCoin)!!.supersededByTxid!!.toHex())

        val restored = newHandler().onLoadWalletList().single()
        assertEquals(listOf(survivor.toHex()), restored.unconfirmedOutgoingTxRecords.map { it.txid.toHex() })
        assertEquals(
            setOf(sharedCoin, ownCoin).associate { it.toHex() to (survivor.toHex() to 0) },
            restored.unconfirmedInputCoins.associate {
                it.outpoint.toHex() to (it.spendingTxid.toHex() to it.spenderContext)
            },
        )
    }

    @Test
    fun shouldHandOverTheOtherUnconfirmedTransactionsApartFromTheSends() = runTest {
        seedCoinsToSend(coins = 2)
        val send = ByteArray(32) { 92 }
        val undecodable = ByteArray(32) { 93 }
        val lost = ByteArray(32) { 99 }
        val lostCoin = makeOutpoint(sendFundingTxid, 1)
        recordSend(send, makeOutpoint(sendFundingTxid, 0), firstSeen = 1_700_000_100)
        // Received: it spends no coin of the wallet.
        recordSend(undecodable, makeOutpoint(ByteArray(32) { 97 }, 0), firstSeen = 1_700_000_110)
        recordedInputs.remove(undecodable.toHex())
        // Its only coin went to the winner, so no unspent coin names it any more.
        recordSend(lost, lostCoin, firstSeen = 1_700_000_120)
        recordSend(ByteArray(32) { 98 }, lostCoin, firstSeen = 1_700_000_200, context = 2, blockHeight = 101)

        val restored = newHandler().onLoadWalletList().single()
        assertEquals(listOf(send.toHex()), restored.unconfirmedOutgoingTxRecords.map { it.txid.toHex() })
        assertEquals(
            setOf(undecodable.toHex(), lost.toHex()),
            restored.unconfirmedRelatedTxRecords.map { it.txid.toHex() }.toSet(),
        )
        assertEquals(2, restored.unconfirmedInputCoins.size)
    }

    @Test
    fun shouldLeaveOutAFinalizedAssetLockWhoseSpentCoinCouldNotBeMarked() = runTest {
        val faults = useFaultedDatabase("UPDATE txos SET isSpent = 1, lastUpdated = ? WHERE outpoint")
        seedCoinsToSend(coins = 1)
        val coin = makeOutpoint(sendFundingTxid, 0)
        val lockTxid = ByteArray(32) { 96 }
        // The lock is stored first, so nothing marks the coin when its funding transaction arrives.
        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = makeOutpoint(lockTxid, 0),
            transactionBytes = lockTxid.copyOf(20),
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = 40_000,
            status = 2, // InstantSendLocked
            proofBytes = null,
        )
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))
        recordSend(lockTxid, coin, firstSeen = 1_700_000_100)

        faults.armed = true
        assertEquals(emptyList<String>(), replayedAfterRelaunch())
        assertFalse("the mark must have failed", db.txoDao().getByOutpoint(coin)!!.isSpent)
    }

    @Test
    fun shouldLogTheAgeOfOfferedSendsAndNothingForAWalletWithoutAny() = runTest {
        seedCoinsToSend(coins = 1)
        org.robolectric.shadows.ShadowLog.clear()
        assertEquals(emptyList<String>(), replayedAfterRelaunch())
        assertEquals(emptyList<String>(), unconfirmedSendLogLines())

        recordSend(ByteArray(32) { 92 }, makeOutpoint(sendFundingTxid, 0), firstSeen = 1_700_000_100)
        assertEquals(1, replayedAfterRelaunch().size)
        val line = unconfirmedSendLogLines().single()
        assertTrue(line, line.contains("offered=1 olderThanDay=1 "))
    }

    @Test
    fun shouldFailTheLoadWhenTheOtherUnconfirmedTransactionsCannotBeRead() = runTest {
        // Without them a send built on a dead one would pass for a live one.
        val faults = useFaultedDatabase(
            "SELECT * FROM transactions WHERE transactions.context < 2 AND transactions.blockHeight = 0 " +
                "AND length(transactions.txid) = 32 AND length(transactions.transactionData) > 0 AND (EXISTS",
        )
        seedCoinsToSend(coins = 1)
        val send = ByteArray(32) { 92 }
        recordSend(send, makeOutpoint(sendFundingTxid, 0), firstSeen = 1_700_000_100)

        assertEquals(listOf(send.toHex()), replayedAfterRelaunch())

        faults.armed = true
        assertThrows(SQLiteException::class.java) { replayedAfterRelaunch() }
    }

    @Test
    fun sweptTransactionIsDeletedAndFreesOnlyItsOwnInputs() = runTest {
        // A recorded spend that a later, final transaction beat to an input
        // can never confirm; Rust drops it and names it here. The mirror has
        // to drop it too — otherwise the row comes back on the next load and
        // re-creates a balance the wallet already corrected.
        //
        // Shape: the loser (unconfirmed, as every swept loser is) spends A
        // and B; the winner is wallet-relevant, in-block, and takes only A.
        // A must stay out of the restore set, B must return to it.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 41 }
        val sweptTxid = ByteArray(32) { 42 }
        val winnerTxid = ByteArray(32) { 44 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 140_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        // A (vout 0) and B (vout 1).
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 1, 40_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // The doomed transaction: mempool context — upstream only ever
        // sweeps unconfirmed records, so its inputs are linked to it without
        // `isSpent` ever flipping.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sweptTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -140_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0) + makeOutpoint(fundingTxid, 1), 2,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, sweptTxid)
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 1, sweptTxid)
        handler.onWalletChangesetUtxoAdded(
            walletId, sweptTxid, 0, 60_000, "yUtxoAddr", ByteArray(25) { 6 },
            0, false, false, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertFalse(
            "a pre-block spender links but must not flip isSpent",
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent,
        )

        // The winner confirms, taking A, then the sweep runs — the ordering
        // the persist path guarantees inside one round.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, winnerTxid, ByteArray(10) { 6 }, 2, 102, ByteArray(32) { 9 },
            1_700_000_200, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_150,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, winnerTxid)
        sweep(handler, walletId, listOf(sweptTxid), winnerTxid, listOf(makeOutpoint(fundingTxid, 1)), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertNull("the swept transaction row is gone", db.transactionDao().getByTxid(sweptTxid))
        assertNull(
            "the change it created is gone with it",
            db.txoDao().getByOutpoint(makeOutpoint(sweptTxid, 0)),
        )
        assertNotNull("the funding transaction is untouched", db.transactionDao().getByTxid(fundingTxid))

        val winnerTaken = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!
        assertTrue("the coin the winner took stays spent", winnerTaken.isSpent)
        assertTrue(winnerTxid.contentEquals(winnerTaken.spendingTxid))

        // B was only ever claimed by the loser, so it is spendable again.
        val released = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 1))!!
        assertFalse("the loser's own input is free again", released.isSpent)
        assertNull(released.spendingTxid)
        val restored = handler.onLoadWalletList().single().utxos.single()
        assertEquals(1, restored.vout)
    }

    @Test
    fun anAbsentWinnerStillKeepsItsOwnInputSpent() = runTest {
        // The winner can spend our coin and pay only outside addresses. It
        // sweeps the loser all the same, but no record for it ever reaches
        // the persister — so nothing in this store could work out that the
        // coin is gone. Upstream can, and reports it by leaving the coin out
        // of the released set. A swept loser is unconfirmed, so its input is
        // linked at `isSpent = 0`; deleting the loser and stopping there
        // would return a coin the chain has already spent as spendable.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 45 }
        val sweptTxid = ByteArray(32) { 46 }
        val irrelevantWinner = ByteArray(32) { 47 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sweptTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, sweptTxid)
        handler.onChangesetEnd(walletId, success = true)
        assertFalse(db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent)

        handler.onChangesetBegin(walletId)
        // Upstream knows the winner took this coin even though it never
        // reports the winner itself, so nothing is released.
        sweep(handler, walletId, listOf(sweptTxid), irrelevantWinner, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertNull(db.transactionDao().getByTxid(sweptTxid))
        val held = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!
        assertTrue("the coin the unrecorded winner may have taken is held", held.isSpent)
        assertNull("with no spender invented for it", held.spendingTxid)
        assertTrue(
            "but with the winner stamped, the same attribution SQLite " +
                "records as spent_in_txid",
            irrelevantWinner.contentEquals(held.supersededByTxid),
        )
        assertTrue(
            "and it stays out of the restore set",
            handler.onLoadWalletList().single().utxos.isEmpty(),
        )

    }

    @Test
    fun aStampedUnlinkedCoinTheWalletRedeliversUnspentFollowsTheWallet() = runTest {
        // The rule this test USED to pin was the opposite — "a re-delivery
        // cannot outrank the sweep's verdict, only a release frees a
        // stamped hold". That rule locked a real coin out forever: a
        // materialised coin is one the wallet knows, any network-final
        // spender of a coin it knows is wallet-relevant by BIP158 prevout
        // matching, so the wallet's own scan re-discovers the spend — and
        // if it instead re-delivers the coin UNSPENT, the winner was reorged
        // out (or was never mined) and there is nothing to hold it against.
        // On this side of the FFI a row at `isSpent = true` is never
        // restored to Rust again, so refusing meant the coin was gone for
        // good. Same answer as the SQLite store's upsert valve, which now
        // holds only never-materialised placeholders: a stamped, UNLINKED
        // row the wallet hands back as a UTXO is cleared, stamp included.
        // Only a row LINKED to a settled spender (IS-locked or better)
        // keeps its flag — confirmed evidence a re-delivery never displaces.
        seedWalletWithAddress(walletId, "yUtxoAddr")
        val fundingTxid = ByteArray(32) { 48 }
        val coin = makeOutpoint(fundingTxid, 0)
        val loserTxid = ByteArray(32) { 49 }
        val irrelevantWinner = ByteArray(32) { 54 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_050,
            coin, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        sweepRound(walletId, listOf(loserTxid), irrelevantWinner)
        val held = db.txoDao().getByOutpoint(coin)!!
        assertTrue("sanity: held by the stamp, unlinked", held.isSpent && held.spendingTxid == null)
        assertTrue(irrelevantWinner.contentEquals(held.supersededByTxid))

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val redelivered = db.txoDao().getByOutpoint(coin)!!
        assertFalse("the wallet re-delivering the coin unspent lifts the hold", redelivered.isSpent)
        assertNull("stamp included", redelivered.supersededByTxid)
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun aWinnersLateSpentEmitDoesNotDowngradeAStampedHold() = runTest {
        // The winner's own record can reach this store only after the sweep
        // and the funding TXO already did — IS-locked, not yet in a block.
        // Its record pass is monotonic and merely links the spender, but
        // the utxos_spent emit that rides with it resolved the in-block
        // gate to false and wrote it, flipping a durable stamped hold back
        // into the restore set until the winner confirmed — contradicting
        // the verdict the sweep already recorded.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 56 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        val loserTxid = ByteArray(32) { 57 }
        val winnerTxid = ByteArray(32) { 58 }

        // The doomed spend, before its funding output.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // The sweep holds the claim; the funding TXO then materializes it
        // as a stamped hold.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(loserTxid), winnerTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertTrue(db.txoDao().getByOutpoint(pOutpoint)!!.isSpent)

        // The winner's own record finally arrives, IS-locked (context 1 <
        // in-block), with the spent emit riding along the way a real round
        // delivers both.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, winnerTxid, ByteArray(10) { 6 }, 1, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_060,
            pOutpoint, 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, winnerTxid)
        handler.onChangesetEnd(walletId, success = true)

        val held = db.txoDao().getByOutpoint(pOutpoint)!!
        assertTrue(
            "the winner's own unconfirmed arrival must not downgrade the stamped hold",
            held.isSpent,
        )
        assertTrue(winnerTxid.contentEquals(held.supersededByTxid))
        assertTrue(
            "the spender is linked all the same",
            winnerTxid.contentEquals(held.spendingTxid),
        )
        assertTrue(handler.onLoadWalletList().single().utxos.isEmpty())
    }

    @Test
    fun aReleaseNamingACoinASettledSpenderStillClaimsIsRefused() = runTest {
        // The pruned-finalized-release defect, on this store's terms: a
        // chainlocked spender F is pruned upstream to a bare txid, so a
        // later loser L that pays this wallet while reusing F's input (plus
        // an attacker-owned one) sweeps with F's coin wrongly named in
        // `releasedOutpoints`. F's row and its `spendingTxid` link survive
        // HERE, and the link guard keeps L's record pass from stealing the
        // attribution — so the release pass finds F's coin linked to a
        // stored network-final spender and refuses it, while the coin only
        // L claimed still comes free in the same batch. The restore surface is the
        // restart: what `onLoadWalletList` hands back is what a relaunch
        // spends from.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 60 }
        val settledCoin = makeOutpoint(fundingTxid, 0)
        val losersOwnCoin = makeOutpoint(fundingTxid, 1)
        val attackerInput = makeOutpoint(ByteArray(32) { 61 }, 0)
        val finalizedTxid = ByteArray(32) { 62 }
        val loserTxid = ByteArray(32) { 63 }
        val winnerTxid = ByteArray(32) { 64 }

        // Fund both coins.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 200_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 1, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // F: the chainlocked spender of `settledCoin` — upstream keeps only
        // its txid from here on; this store keeps the row and the link.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, finalizedTxid, ByteArray(10) { 5 }, 3, 120, ByteArray(32) { 8 },
            1_700_000_100, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_050,
            settledCoin, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        val linked = db.txoDao().getByOutpoint(settledCoin)!!
        assertTrue("sanity: F's spend marked", linked.isSpent)
        assertTrue("sanity: F holds the link", finalizedTxid.contentEquals(linked.spendingTxid))

        // L: arrives after F's pruning — pays this wallet, reuses F's input
        // alongside the attacker's and one coin of its own. Its record pass
        // must NOT steal F's link.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 6 }, 0, 0, ByteArray(32),
            0, 0, "Standard", 0, 50_000, 0, false, "", 1_700_000_200,
            settledCoin + attackerInput + losersOwnCoin, 3,
        )
        handler.onChangesetEnd(walletId, success = true)
        val guarded = db.txoDao().getByOutpoint(settledCoin)!!
        assertTrue(
            "a settled spender's link is not stolen by a conflicting record",
            finalizedTxid.contentEquals(guarded.spendingTxid),
        )
        assertTrue(
            "the loser's own coin links normally",
            loserTxid.contentEquals(db.txoDao().getByOutpoint(losersOwnCoin)!!.spendingTxid),
        )

        // W (final) beats L on the attacker input alone. Upstream's release
        // set — computed from live records that no longer include F — wrongly
        // names F's coin alongside the loser's own.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(loserTxid), winnerTxid, listOf(settledCoin, losersOwnCoin), 400)
        handler.onChangesetEnd(walletId, success = true)

        val settled = db.txoDao().getByOutpoint(settledCoin)!!
        assertTrue(
            "a released coin a settled stored spender still claims must stay spent",
            settled.isSpent,
        )
        assertTrue(finalizedTxid.contentEquals(settled.spendingTxid))
        val freed = db.txoDao().getByOutpoint(losersOwnCoin)!!
        assertFalse("a coin only the swept loser claimed must come free", freed.isSpent)
        assertNull(freed.spendingTxid)
        assertEquals(
            "the restore surface hands back exactly the freed coin",
            1,
            handler.onLoadWalletList().single().utxos.size,
        )
    }

    @Test
    fun aPreStampHoldStillFreesOnRedelivery() = runTest {
        // The same rule as
        // aStampedUnlinkedCoinTheWalletRedeliversUnspentFollowsTheWallet,
        // for the shape no current writer produces: a coin held spent with
        // neither a spender nor a `supersededByTxid` stamp. An UNLINKED row
        // follows the wallet whatever it carries, so the wallet
        // re-delivering it as a UTXO lifts the mark; only a link is spend
        // evidence a re-delivery leaves alone.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 55 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        db.transactionDao().upsert(
            TransactionEntity(txid = fundingTxid, transactionData = ByteArray(0)),
        )
        db.txoDao().upsert(
            TxoEntity(
                outpoint = pOutpoint,
                vout = 0,
                amount = 100_000,
                address = "yUtxoAddr",
                isSpent = true,
                walletId = walletId,
                txid = fundingTxid,
            ),
        )

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        assertFalse(
            "a hold with nothing durable behind it frees on re-delivery",
            db.txoDao().getByOutpoint(pOutpoint)!!.isSpent,
        )
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun aReleasedCoinAlreadyReclaimedInTheSameRoundKeepsItsNewSpender() = runTest {
        // A round can carry both a release and a later transaction that
        // legitimately spends the freed coin: merging folds several events
        // together, and every record is written before sweeps are processed.
        // By the time the release runs the coin is claimed again, and freeing
        // it would hand a spent coin back to the restore set.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 50 }
        val sweptTxid = ByteArray(32) { 51 }
        val winnerTxid = ByteArray(32) { 52 }
        val reclaimerTxid = ByteArray(32) { 53 }
        val freedCoin = makeOutpoint(fundingTxid, 1)

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 140_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 1, 40_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // The doomed transaction claims both coins, unconfirmed as every
        // swept loser is.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sweptTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -140_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0) + freedCoin, 2,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, sweptTxid)
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 1, sweptTxid)
        handler.onChangesetEnd(walletId, success = true)

        // One round now carries the winner, the sweep releasing the coin the
        // winner did not take, and a later transaction that already spent
        // that freed coin. Records are applied first, sweeps last.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, winnerTxid, ByteArray(10) { 6 }, 2, 101, ByteArray(32) { 8 },
            1_700_000_100, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_090,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, winnerTxid)
        recordTransaction(
            handler,
            walletId, reclaimerTxid, ByteArray(10) { 7 }, 2, 102, ByteArray(32) { 9 },
            1_700_000_200, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_150,
            freedCoin, 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 1, reclaimerTxid)
        sweep(handler, walletId, listOf(sweptTxid), winnerTxid, listOf(freedCoin), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertNull("the swept transaction row is still gone", db.transactionDao().getByTxid(sweptTxid))

        val reclaimed = db.txoDao().getByOutpoint(freedCoin)!!
        assertTrue(
            "the later spender keeps its claim",
            reclaimerTxid.contentEquals(reclaimed.spendingTxid),
        )
        assertTrue("so the coin stays spent", reclaimed.isSpent)
        assertTrue(
            "and never returns to the restore set",
            handler.onLoadWalletList().single().utxos.isEmpty(),
        )
    }

    @Test
    fun aLaterSweepKeepingACoinSpentOverridesAnEarlierRelease() = runTest {
        // JNI delivers one call per sweep batch, in order. The first frees a
        // coin, a second transaction spends it, and the second sweep removes
        // that spender while freeing nothing — its own winner took the coin.
        // The later answer has to win, which is what applying the calls in
        // sequence gives: each one holds its losers' inputs before releasing.
        seedWalletWithAddress(walletId, "yUtxoAddr")

        val fundingTxid = ByteArray(32) { 70 }
        val firstLoser = ByteArray(32) { 71 }
        val secondLoser = ByteArray(32) { 72 }
        val contested = makeOutpoint(fundingTxid, 0)

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Both losers claim the coin; each is unconfirmed, as swept losers are.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, firstLoser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_050,
            contested, 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, firstLoser)
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoser, ByteArray(10) { 6 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -100_000, 0, false, "", 1_700_000_100,
            contested, 1,
        )
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, secondLoser)
        handler.onChangesetEnd(walletId, success = true)

        // One round, two batches, in order.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(firstLoser), ByteArray(32) { 73 }, listOf(contested), 400)
        sweep(handler, walletId, listOf(secondLoser), ByteArray(32) { 74 }, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        val row = db.txoDao().getByOutpoint(contested)!!
        assertTrue("the later sweep kept the coin spent", row.isSpent)
        assertTrue(
            "so it stays out of the restore set",
            handler.onLoadWalletList().single().utxos.isEmpty(),
        )
    }

    /**
     * Seed the review finding's exact shape: one loser transaction shared by
     * two wallets, spending one coin from each. Upstream computes each
     * wallet's released set independently
     * (`per_wallet_released_outpoints`), and neither wallet's own winner row
     * is ever created here — matching the "the winner can pay only outside
     * addresses" case the released set exists to handle. Both coins live in
     * the same funding transaction purely for setup convenience; what makes
     * the loser shared is that it spends a TXO owned by each wallet.
     *
     * Returns the funding txid and the loser txid so callers can build the
     * outpoints and drive the sweep.
     */
    private suspend fun seedSharedLoserAcrossTwoWallets(walletA: ByteArray, walletB: ByteArray): Pair<ByteArray, ByteArray> {
        handler.onPersistWalletMetadata(walletA, testnet, groupId, 0)
        handler.onPersistWalletMetadata(walletB, testnet, groupId, 0)
        // Distinct xpubs — `accountExtendedPubKeyBytes` carries a unique
        // index, so two accounts sharing one would silently fail the second
        // registration (`guarded` swallows the constraint violation).
        handler.onPersistAccountRegistration(
            walletA, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
        handler.onPersistAccountRegistration(
            walletB, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 31 },
        )
        val accountA = db.accountDao().observeByWallet(walletA).first().single()
        val accountB = db.accountDao().observeByWallet(walletB).first().single()
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletA,
                address = "yWalletA", poolTypeTag = 0, addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/0", accountId = accountA.id,
            ),
        )
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletB,
                address = "yWalletB", poolTypeTag = 0, addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/0", accountId = accountB.id,
            ),
        )

        val fundingTxid = ByteArray(32) { 80 }
        val loserTxid = ByteArray(32) { 81 }

        // P (vout 0) — wallet A's coin.
        handler.onChangesetBegin(walletA)
        recordTransaction(
            handler,
            walletA, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 140_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletA, fundingTxid, 0, 100_000, "yWalletA", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletA, success = true)

        // Q (vout 1) — wallet B's coin, same funding transaction.
        handler.onChangesetBegin(walletB)
        handler.onWalletChangesetUtxoAdded(
            walletB, fundingTxid, 1, 40_000, "yWalletB", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletB, success = true)

        // The shared loser: unconfirmed, spends both P and Q.
        handler.onChangesetBegin(walletA)
        recordTransaction(
            handler,
            walletA, loserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -140_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0) + makeOutpoint(fundingTxid, 1), 2,
        )
        handler.onWalletChangesetUtxoSpent(walletA, fundingTxid, 0, loserTxid)
        handler.onWalletChangesetUtxoSpent(walletA, fundingTxid, 1, loserTxid)
        handler.onChangesetEnd(walletA, success = true)

        return fundingTxid to loserTxid
    }

    /**
     * [outpoint] is as its wallet last knew it: unspent, unstamped, and with
     * the one claim that lets the wallet's own sweep of [loser] find it.
     */
    private suspend fun assertLeftToItsWallet(outpoint: ByteArray, loser: ByteArray, wallet: ByteArray) {
        val coin = db.txoDao().getByOutpoint(outpoint)!!
        assertFalse("another wallet's sweep must not spend the coin", coin.isSpent)
        assertNull("nor hold it", coin.supersededByTxid)
        assertNull("the link to the dead loser is detached", coin.spendingTxid)
        val claim = db.documentDao().getPendingInputsByOutpoint(outpoint).single()
        assertTrue(claim.isDetached && wallet.contentEquals(claim.walletId) && loser.contentEquals(claim.spendingTxid))
    }

    @Test
    fun sharedLoserAppliesEachWalletsOwnReleaseSetRegardlessOfOrder_walletBThenWalletA() = runTest {
        // The FIRST callback that sees the sweep deletes the loser's row
        // outright, and holds its own wallet's coins. The winner is in a block
        // wallet A has not recorded, so A's coin is left as A knew it, with a
        // claim that outlives the row. Each wallet's own callback then applies
        // ITS released set to ITS rows, by outpoint, so a later callback for
        // the same loser, finding no row, still frees what it was entitled to.
        // Wallet B (which releases nothing) runs first.
        val walletB = ByteArray(32) { 9 }
        val (fundingTxid, loserTxid) = seedSharedLoserAcrossTwoWallets(walletId, walletB)
        val winnerTxid = ByteArray(32) { 82 }
        val p = makeOutpoint(fundingTxid, 0)
        val q = makeOutpoint(fundingTxid, 1)

        sweepRound(walletB, listOf(loserTxid), winnerTxid)

        assertNull(
            "the first callback deletes the shared row — the hold outlives it",
            db.transactionDao().getByTxid(loserTxid),
        )
        assertLeftToItsWallet(p, loserTxid, walletId)

        // Wallet A second: the loser's row is gone, and its release of P
        // still lands by outpoint.
        sweepRound(walletId, listOf(loserTxid), winnerTxid, released = listOf(p))

        val freedP = db.txoDao().getByOutpoint(p)!!
        assertFalse("wallet A's own release must free its own coin", freedP.isSpent)
        assertNull(freedP.spendingTxid)
        assertNull(freedP.supersededByTxid)
        assertTrue("the claim goes with it", db.documentDao().getPendingInputsByOutpoint(p).isEmpty())

        val heldQ = db.txoDao().getByOutpoint(q)!!
        assertTrue("wallet B's own decision to hold Q survives wallet A's callback", heldQ.isSpent)
        assertNull(heldQ.spendingTxid)
        assertTrue(winnerTxid.contentEquals(heldQ.supersededByTxid))
    }

    @Test
    fun sharedLoserAppliesEachWalletsOwnReleaseSetRegardlessOfOrder_walletAThenWalletB() = runTest {
        // Mirror of the ordering above: wallet A (which releases P) runs
        // first and leaves B's coin to B; B's callback releases nothing. The
        // end state must be the same.
        val walletB = ByteArray(32) { 9 }
        val (fundingTxid, loserTxid) = seedSharedLoserAcrossTwoWallets(walletId, walletB)
        val winnerTxid = ByteArray(32) { 92 }
        val p = makeOutpoint(fundingTxid, 0)
        val q = makeOutpoint(fundingTxid, 1)

        sweepRound(walletId, listOf(loserTxid), winnerTxid, released = listOf(p))

        assertNull("the first callback deletes the shared row", db.transactionDao().getByTxid(loserTxid))
        assertLeftToItsWallet(q, loserTxid, walletB)
        assertFalse("wallet A's own coin came free at once", db.txoDao().getByOutpoint(p)!!.isSpent)

        sweepRound(walletB, listOf(loserTxid), winnerTxid)

        val freedP = db.txoDao().getByOutpoint(p)!!
        assertFalse("wallet A's earlier release must survive wallet B's callback", freedP.isSpent)
        assertNull(freedP.spendingTxid)

        val stillHeldQ = db.txoDao().getByOutpoint(q)!!
        assertTrue("wallet B's own sweep holds its coin", stillHeldQ.isSpent)
        assertTrue(winnerTxid.contentEquals(stillHeldQ.supersededByTxid))
        assertNull(stillHeldQ.spendingTxid)
        assertTrue("the claim has done its work", db.documentDao().getPendingInputsByOutpoint(q).isEmpty())
    }

    /**
     * [seedSharedLoserAcrossTwoWallets] plus an output of the loser's own —
     * phantom money, since a transaction that never confirms funded
     * nothing. Driven through the ordinary [onWalletChangesetUtxoAdded]
     * write path, the same as every other row in this fixture, rather than
     * reaching into the DB directly.
     */
    private suspend fun seedSharedLoserWithOwnOutputAcrossTwoWallets(
        walletA: ByteArray,
        walletB: ByteArray,
    ): Pair<ByteArray, ByteArray> {
        val (fundingTxid, loserTxid) = seedSharedLoserAcrossTwoWallets(walletA, walletB)
        handler.onChangesetBegin(walletA)
        handler.onWalletChangesetUtxoAdded(
            walletA, loserTxid, 2, 60_000, "yLoserChange", ByteArray(25) { 6 },
            0, false, false, false, false,
        )
        handler.onChangesetEnd(walletA, success = true)
        return fundingTxid to loserTxid
    }

    @Test
    fun sharedLoserOutputAndCoreTxRecordAreExcludedAfterOnlyOneWalletsCallbackCommits() = runTest {
        // `commit_batch` calls `store()` once per wallet and each commits
        // independently, so wallet A's callback may never arrive at all — a
        // crash, a rejection, or simply never coming. One committed callback
        // must already be the whole removal: the row and its phantom output
        // gone, and `onGetCoreTxRecord` blind to it. A's coin is A's to decide:
        // the winner is mined in a block A has not recorded, so the coin stays
        // as A knew it until A's own sweep.
        val walletB = ByteArray(32) { 9 }
        val (fundingTxid, loserTxid) = seedSharedLoserWithOwnOutputAcrossTwoWallets(walletId, walletB)
        val winnerTxid = ByteArray(32) { 82 }
        val p = makeOutpoint(fundingTxid, 0)
        val phantomOutput = makeOutpoint(loserTxid, 2)

        // Only wallet B's callback ever runs, and it releases nothing.
        sweepRound(walletB, listOf(loserTxid), winnerTxid)

        assertNull("one committed callback deletes the row", db.transactionDao().getByTxid(loserTxid))
        assertNull("and the loser's own output with it", db.txoDao().getByOutpoint(phantomOutput))
        assertLeftToItsWallet(p, loserTxid, walletId)

        assertNull(
            "wallet A must not read the swept loser back as a live transaction",
            handler.onGetCoreTxRecord(walletId, loserTxid),
        )
        fun utxosA(h: PlatformWalletPersistenceHandler) =
            h.onLoadWalletList().first { it.walletId.contentEquals(walletId) }.utxos.map { makeOutpoint(it.prevTxid, it.vout).toHex() }
        assertEquals("the phantom output is not restorable", listOf(p.toHex()), utxosA(handler))

        // A's own sweep holds the coin, and a restart brings neither back.
        sweepRound(walletId, listOf(loserTxid), winnerTxid)
        val heldP = db.txoDao().getByOutpoint(p)!!
        assertTrue("wallet A's coin is held by its own sweep", heldP.isSpent)
        assertTrue(winnerTxid.contentEquals(heldP.supersededByTxid))
        val restarted = newHandler()
        assertNull("the phantom output must not resurrect across a restart", db.txoDao().getByOutpoint(phantomOutput))
        assertNull(restarted.onGetCoreTxRecord(walletId, loserTxid))
        assertTrue("neither coin is handed back as restorable", utxosA(restarted).isEmpty())
    }

    @Test
    fun twoWalletsEachReleaseTheirOwnPendingClaimOnASharedLoser() = runTest {
        // A shared loser holds one unresolved pending claim per wallet.
        // Upstream computes each wallet's released set from that wallet's
        // own records (every input of the loser that the winner did not
        // take and no surviving record of that wallet still claims), so
        // both wallets name both coins. The first callback (A) deletes its
        // own released claim and the row. It detaches B's claim: B's verdict
        // is not in yet, and the winner is in a block B has not recorded.
        // B's callback, finding no row, still finds its claim by the loser's
        // txid and deletes it. No row and no claim survives, and never a freed
        // tombstone.
        val walletB = ByteArray(32) { 8 }
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistWalletMetadata(walletB, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 65 }
        val pA = makeOutpoint(fundingTxid, 8)
        val pB = makeOutpoint(fundingTxid, 9)
        val loserTxid = ByteArray(32) { 66 }
        val winnerTxid = ByteArray(32) { 67 }

        // The loser's row plus one still-unfunded pending claim per wallet
        // — what each wallet's own record pass would have staged.
        db.transactionDao().upsert(
            TransactionEntity(txid = loserTxid, transactionData = ByteArray(10) { 5 }),
        )
        registerInputs(loserTxid, listOf(pA, pB))
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = pA, inputIndex = 0, spendingTxid = loserTxid,
                spendingTransactionTxid = loserTxid, walletId = walletId,
            ),
        )
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = pB, inputIndex = 1, spendingTxid = loserTxid,
                spendingTransactionTxid = loserTxid, walletId = walletB,
            ),
        )

        sweepRound(walletId, listOf(loserTxid), winnerTxid, released = listOf(pA, pB))
        assertNull("the first callback deletes the row", db.transactionDao().getByTxid(loserTxid))
        assertTrue("A's released claim is deleted outright", db.documentDao().getPendingInputsByOutpoint(pA).isEmpty())
        val heldB = db.documentDao().getPendingInputsByOutpoint(pB).single()
        assertTrue("B's claim is left to B's own verdict", heldB.isDetached)
        assertTrue(walletB.contentEquals(heldB.walletId))
        assertTrue(loserTxid.contentEquals(heldB.spendingTxid))

        sweepRound(walletB, listOf(loserTxid), winnerTxid, released = listOf(pA, pB))
        assertTrue(
            "B's release reaches its claim with the row already gone",
            db.documentDao().getPendingInputsByOutpoint(pB).isEmpty(),
        )
        assertTrue(db.documentDao().getPendingInputsByOutpoint(pA).isEmpty())
    }

    @Test
    fun aReinstatingRecordInALaterRoundRevivesASweptTransactionAndItsOutputs() = runTest {
        // Cross-round reinstatement: the sweep and its reinstating record
        // land in two SEPARATE callback rounds. Upstream's sweep state is
        // not monotonic — per CoreChangeSet::merge's documented
        // IS-lock-precedence sequence, a transaction swept by an IS-locked
        // conflict can return chainlocked and sweep that conflict in turn —
        // and the sweep deleted the row outright, so the later record is
        // simply an ordinary record of a txid this store no longer holds:
        // nothing marks it as "the reinstating one", nothing can refuse it,
        // and its output rides along in the same round.
        val walletB = ByteArray(32) { 9 }
        val (fundingTxid, loserTxid) = seedSharedLoserWithOwnOutputAcrossTwoWallets(walletId, walletB)
        val winnerTxid = ByteArray(32) { 82 }
        val p = makeOutpoint(fundingTxid, 0)
        val phantomOutput = makeOutpoint(loserTxid, 2)

        // Round 1: only wallet B's own sweep callback runs, releasing
        // nothing — the row, the phantom output and A's coin's link are gone;
        // A's coin is left to A.
        sweepRound(walletB, listOf(loserTxid), winnerTxid)
        assertNull("sanity: the row is gone after round 1", db.transactionDao().getByTxid(loserTxid))
        assertNull("sanity: the loser's own output is gone after round 1", db.txoDao().getByOutpoint(phantomOutput))
        assertLeftToItsWallet(p, loserTxid, walletId)

        // Round 2, a SEPARATE callback: the wallet returns chainlocked, with
        // its own output riding along — transaction before utxo per the
        // JNI bridge's account ordering.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 5 }, 3, 200, ByteArray(32) { 8 },
            1_700_000_200, 1, "Standard", 0, -140_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, loserTxid, 2, 60_000, "yLoserChange", ByteArray(25) { 6 },
            200, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val reinstated = db.transactionDao().getByTxid(loserTxid)!!
        assertEquals(200, reinstated.blockHeight)

        val revivedOutput = db.txoDao().getByOutpoint(phantomOutput)
        assertNotNull("the reinstated transaction's own output must come back", revivedOutput)
        assertEquals(60_000L, revivedOutput!!.amount)

        val reclaimedP = db.txoDao().getByOutpoint(p)!!
        assertTrue("wallet A's coin stays spent — now by its own live record", reclaimedP.isSpent)
        assertTrue(
            "the unlinked row adopts the reinstated spender's link",
            loserTxid.contentEquals(reclaimedP.spendingTxid),
        )
        assertTrue("which is all that is left of the claim", db.documentDao().getPendingInputsByOutpoint(p).isEmpty())

        assertNotNull(
            "wallet A must be able to read the reinstated transaction as live again",
            handler.onGetCoreTxRecord(walletId, loserTxid),
        )

        // "Restart": the reinstatement has to be durable.
        val restarted = newHandler()
        assertNotNull("the reinstatement must survive a restart", db.transactionDao().getByTxid(loserTxid))
        assertNotNull("the revived output must survive a restart", db.txoDao().getByOutpoint(phantomOutput))
        assertTrue("the reclaimed input must survive a restart", db.txoDao().getByOutpoint(p)!!.isSpent)
        assertNotNull(
            "the reinstated transaction must still be readable as live after a restart",
            restarted.onGetCoreTxRecord(walletId, loserTxid),
        )
    }

    @Test
    fun aSweepReleasingMoreOutpointsThanSqliteCanBindStillCommits() = runTest {
        // The released set's size follows the input count of a transaction a
        // remote sender chooses, so it is not bounded by anything this wallet
        // controls. Binding it one variable per outpoint crosses the
        // 999-variable ceiling API 29's framework SQLite still carries: the
        // statement throws, the whole atomic round fails, and the watermark
        // freezes on a loser that would be re-swept into the same failure
        // after every restart.
        //
        // The count is far past 999 because this suite runs on the host's
        // SQLite, whose own ceiling is much higher — at 1200 the pre-fix code
        // passed here while still being broken on API 29. What this pins is
        // therefore the property that matters, that the query arity does not
        // grow with the set at all, rather than one platform's exact limit.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )

        val loser = ByteArray(32) { 80 }
        // Comfortably past the limit, and past the 1000-variable default of
        // newer SQLite too.
        val released = (0 until 40000).map { i ->
            makeOutpoint(ByteArray(32) { 81 }, i)
        }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -1_000, 0, false, "", 1_700_000_000,
            ByteArray(0), 0,
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        val code = sweep(handler, walletId, listOf(loser), ByteArray(32) { 82 }, released, 400)
        val committed = handler.onChangesetEnd(walletId, success = true)

        assertEquals("the sweep callback must not fail on a large release set", 0, code)
        assertEquals(0, committed)
        assertNull("and the round must actually commit", db.transactionDao().getByTxid(loser))
    }

    @Test
    fun sweptTransactionRollsBackWithItsRound() = runTest {
        // The deletion is staged in the same buffered transaction as every
        // other write in the round, so a round that fails must not take the
        // rows with it.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val txid = ByteArray(32) { 43 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, txid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(txid), ByteArray(32) { 44 }, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = false)

        assertNotNull(db.transactionDao().getByTxid(txid))
    }

    @Test
    fun spendBeforeFundingReconcilesViaPendingInputAndExcludesFromRestore() = runTest {
        // CORE-06, out-of-order arrival: an in-block spending tx is persisted
        // BEFORE its funding TXO is known (Rust's utxos_spent slice is empty
        // because the previous output wasn't classified yet). The spend must
        // not be lost — `inputOutpoints` stages a pending-input row that the
        // funding TXO's later upsert drains, so the consumed output is excluded
        // from the restore set instead of being handed back to Rust as
        // spendable. 1:1 mirror of Swift resolveInputOutpoint + upsertUtxo drain.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 41 }
        val spendingTxid = ByteArray(32) { 42 }

        // Changeset 1: the in-block spending tx arrives first. Its funding TXO
        // is unknown, so a pending-input row is staged (no utxos_spent fires).
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, spendingTxid, ByteArray(10) { 5 }, 2, 101, ByteArray(32) { 8 },
            1_700_000_200, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_100,
            makeOutpoint(fundingTxid, 0), 1, // spends fundingTxid:0 (TXO unknown)
        )
        handler.onChangesetEnd(walletId, success = true)

        val staged = db.documentDao().getPendingInputsByOutpoint(makeOutpoint(fundingTxid, 0))
        assertEquals(1, staged.size)
        assertTrue(spendingTxid.contentEquals(staged.single().spendingTxid))
        // Funding TXO absent → nothing to restore yet.
        assertEquals(0, handler.onLoadWalletList().single().utxos.size)

        // Changeset 2: the funding TXO finally lands. The drain links the spend
        // (in-block → isSpent) and clears the pending row.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val txo = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))
        assertNotNull(txo)
        assertTrue(txo!!.isSpent)
        assertTrue(spendingTxid.contentEquals(txo.spendingTxid!!))
        assertTrue(
            db.documentDao().getPendingInputsByOutpoint(makeOutpoint(fundingTxid, 0)).isEmpty(),
        )
        // The consumed output must NOT be handed back to Rust as spendable.
        assertEquals(0, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun sweptSpendBeforeFundingSurvivesRestartAndStaysSpentWhenFunded() = runTest {
        // The loser can be persisted before its own funding output ever is
        // (see spendBeforeFundingReconcilesViaPendingInputAndExcludesFromRestore
        // above) — the spend arrives as a `pending_inputs` row rather than a
        // `TxoEntity` update. When the sweep holds that input (it's not in
        // `releasedOutpoints`), there is no TXO row to mark — the only record
        // of the claim is the pending row, which cascades away with the loser
        // it names (`spendingTransactionTxid`'s FK) unless
        // `onWalletChangesetTransactionsSwept` rescues it first. This is the
        // regression the review finding described: seed the pending spend,
        // sweep it, restart the store, and only then let the funding UTXO
        // arrive. The coin must come back spent, attributed to the winner,
        // not as a fresh unspent row.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 61 }
        val sweptTxid = ByteArray(32) { 62 }
        val winnerTxid = ByteArray(32) { 64 }

        // Changeset 1: the doomed spend arrives with no prior
        // `onWalletChangesetUtxoAdded` for `fundingTxid:0` — the funding side
        // of that outpoint has not been observed yet.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sweptTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        assertNull(
            "sanity: the funding TXO has not arrived yet",
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0)),
        )
        assertEquals(
            1,
            db.documentDao().getPendingInputsByOutpoint(makeOutpoint(fundingTxid, 0)).size,
        )

        // Changeset 2: the sweep holds the input (not in `releasedOutpoints`),
        // with nothing on hand to update.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(sweptTxid), winnerTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertNull("the loser is gone", db.transactionDao().getByTxid(sweptTxid))

        // Restart: a fresh persister loading the same on-disk store — same
        // Room database, new handler, matching this suite's own restart
        // idiom (e.g. addressBalanceConflictPreservesDerivationIndicesAcrossRestart above).
        val restarted = newHandler()

        // The funding transaction finally arrives and hands the outpoint
        // back as a UTXO — the ordinary path a rescan or late block takes.
        restarted.onChangesetBegin(walletId)
        restarted.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        restarted.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))
        assertNotNull("the funding UTXO's own upsert must still create the row", coin)
        assertTrue(
            "the winner's claim must survive the loser's deletion, a restart, " +
                "and the funding UTXO's own arrival",
            coin!!.isSpent,
        )
        assertTrue(winnerTxid.contentEquals(coin.supersededByTxid))
        assertEquals(0, restarted.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun aWinnersOwnPendingRowDoesNotEvaporateTheSweepTombstone() = runTest {
        // Records precede sweeps within a round, so a wallet-relevant winner
        // whose own funding side is ALSO unobserved stages an ordinary
        // pending row for the same outpoint moments before the sweep
        // repoints the loser's row into a tombstone. The tombstone keeps the
        // loser's original, older `createdAt`, so the drain's newest-wins
        // pick would select the winner's ordinary row, take the gated
        // branch (`isSpent` stays false until the winner confirms — never,
        // for an IS-locked unconfirmed winner), skip the `supersededByTxid`
        // stamp, and delete every pending row including the tombstone: the
        // durable hold evaporates and the consumed coin re-enters the
        // restore set.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 91 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        val loserTxid = ByteArray(32) { 92 }
        val winnerTxid = ByteArray(32) { 93 }

        // Changeset 1: the doomed spend arrives before its funding output.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // The loser's pending row must be strictly older than the winner's,
        // as it always is in reality — `createdAt` has millisecond
        // resolution and both rows land in the same test-run instant
        // otherwise.
        Thread.sleep(5)

        // Changeset 2: the winner's record (IS-locked, still unconfirmed)
        // and the sweep it caused, records first — the order the persist
        // path guarantees inside one round.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, winnerTxid, ByteArray(10) { 6 }, 1, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_060,
            pOutpoint, 1,
        )
        sweep(handler, walletId, listOf(loserTxid), winnerTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        // Sanity: the coexisting pair this regression is about — the
        // winner's ordinary row plus the repointed tombstone.
        val rows = db.documentDao().getPendingInputsByOutpoint(pOutpoint)
        assertEquals(2, rows.size)
        assertEquals(1, rows.count { it.isSweptTombstone })

        // The funding TXO finally arrives and drains both rows.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(pOutpoint)!!
        assertTrue(
            "the sweep's hold must survive the winner's own coexisting pending row",
            coin.isSpent,
        )
        assertTrue(winnerTxid.contentEquals(coin.supersededByTxid))
        assertTrue(
            "the consumed coin must stay out of the restore set",
            handler.onLoadWalletList().single().utxos.isEmpty(),
        )
    }

    @Test
    fun aBatchSweepingParentAndChildDeletesTheChildsClaimOnTheParentsOutput() = runTest {
        // The multi-loser batch shape upstream's descendant closure always
        // produces — parent P and child C removed together — which no
        // fixture here ever exercised: C spends P:0, still unfunded, so the
        // claim lives as a pending row. Upstream never releases a
        // loser-funded outpoint, so without a co-swept check the sweep
        // tombstones the claim to the winner — and P's chainlocked
        // reinstatement then re-delivers P:0 straight into the
        // tombstone-outranks drain: isSpent = true, supersededByTxid =
        // winner, a hold on a coin the winner never took. A dead parent's
        // output is nobody's coin; the claim must be deleted with the
        // batch.
        seedWalletWithAddress(walletId, "yFundAddr")

        val parentTxid = ByteArray(32) { 101 } // P — record never persisted
        val pOutpoint = makeOutpoint(parentTxid, 0)
        val childTxid = ByteArray(32) { 102 } // C
        val winnerTxid = ByteArray(32) { 103 } // W

        // C arrives spending the still-unfunded P:0 — parked as a pending
        // claim.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, childTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_100,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(1, db.documentDao().getPendingInputsByOutpoint(pOutpoint).size)

        // One batch removes both; upstream excludes P:0 from the released
        // set because its funder is itself a loser.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(parentTxid, childTxid), winnerTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(
            "a claim on a co-swept parent's output must be deleted, not tombstoned",
            db.documentDao().getPendingInputsByOutpoint(pOutpoint).isEmpty(),
        )

        // The chainlocked return: P reinstated with its output re-delivered
        // must land spendable — nothing the batch left behind may hold it.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, parentTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(pOutpoint)!!
        assertFalse(
            "the reinstated parent's output must not be wedged by its dead child's claim",
            coin.isSpent,
        )
        assertNull(coin.supersededByTxid)
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun chainedSweepBeforeFundingReleasesAnEarlierTombstoneOnASecondSweep() = runTest {
        // Regression for the review finding on
        // sweptSpendBeforeFundingSurvivesRestartAndStaysSpentWhenFunded above:
        // that fix repoints a held-but-unfunded pending input at its sweep's
        // winner and detaches it from `spendingTransactionTxid` so it
        // survives the loser's cascade-delete. But a SECOND sweep of that
        // winner — the sweep's staged-row fetch matches
        // `spendingTransactionTxid = :txid`, which the first tombstoning
        // already cleared to null — cannot find the row that way anymore.
        // L spends P; W spends P and Q and sweeps L, holding the still-
        // unfunded P; X spends Q and sweeps W, this time releasing P. P's
        // funding TXO finally arrives and must come back spendable.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 71 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        val qOutpoint = makeOutpoint(ByteArray(32) { 72 }, 0)
        val firstLoserTxid = ByteArray(32) { 73 } // L
        val secondLoserTxid = ByteArray(32) { 74 } // W
        val finalWinnerTxid = ByteArray(32) { 75 } // X

        // L spends only P, and P's funding side has never been observed.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, firstLoserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_070,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // First sweep: W beats L, holding P (still unfunded).
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(firstLoserTxid), secondLoserTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        val tombstone = db.documentDao().getPendingInputsByOutpoint(pOutpoint).single()
        assertTrue("the first sweep must tombstone the pending row", tombstone.isSweptTombstone)
        assertTrue(secondLoserTxid.contentEquals(tombstone.spendingTxid))
        assertNull(
            "the tombstone must have detached from the doomed loser's FK",
            tombstone.spendingTransactionTxid,
        )

        // W's own record — spends P and Q — must be on hand for the second
        // sweep to find, the same requirement any sweep of a wallet-relevant
        // loser has.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_071,
            pOutpoint + qOutpoint, 2,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Second sweep: X beats W, releasing P this time.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(secondLoserTxid), finalWinnerTxid, listOf(pOutpoint), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(
            "a released outpoint's tombstone must not survive a chained sweep",
            db.documentDao().getPendingInputsByOutpoint(pOutpoint).isEmpty(),
        )

        // P's funding TXO finally arrives.
        val restarted = newHandler()
        restarted.onChangesetBegin(walletId)
        restarted.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        restarted.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(pOutpoint)
        assertNotNull(coin)
        assertFalse(
            "the final sweep released this coin, so it must come back spendable " +
                "even though an earlier sweep in the chain had tombstoned it",
            coin!!.isSpent,
        )
    }

    @Test
    fun aReleasedCoinDropsItsDeadWinnersMarker() = runTest {
        // The funding-BEFORE-release ordering of the chained scenario above:
        // the funding TXO arrives between the sweep that held the coin and
        // the sweep that frees it, so the tombstone drains into
        // `TxoEntity.supersededByTxid` and the pending row is gone by the
        // time the release runs. The release must clear that column with
        // the hold: W has no stored row, so its stamp cannot veto, and a
        // released coin keeping its dead winner's marker would read as a
        // durable claim to every later hold on this outpoint.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 96 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        val loserTxid = ByteArray(32) { 97 } // L
        val intermediateWinner = ByteArray(32) { 98 } // W — never recorded here
        val finalWinner = ByteArray(32) { 99 } // X

        // L spends the still-unfunded P.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_090,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // First sweep: W beats L, holding P.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(loserTxid), intermediateWinner, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        // P's funding TXO arrives NOW — the drain consumes the tombstone
        // and stamps the claim onto the row itself.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val stamped = db.txoDao().getByOutpoint(pOutpoint)!!
        assertTrue("sanity: the drained claim holds the coin", stamped.isSpent)
        assertTrue(intermediateWinner.contentEquals(stamped.supersededByTxid))

        // Second sweep: X beats W, and this time upstream frees P.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(intermediateWinner), finalWinner, listOf(pOutpoint), 400)
        handler.onChangesetEnd(walletId, success = true)

        val freed = db.txoDao().getByOutpoint(pOutpoint)!!
        assertFalse("the released coin is spendable again", freed.isSpent)
        assertNull(
            "and its dead winner's marker goes with the hold it carried",
            freed.supersededByTxid,
        )
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun chainedSweepBeforeFundingRepointsAnEarlierTombstoneToTheNewWinner() = runTest {
        // The held (not released) half of the chained scenario above: the
        // second sweep keeps P spent instead of releasing it, and the
        // tombstone must end up attributed to the NEW winner rather than the
        // intermediate one that no longer has a row.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 81 }
        val pOutpoint = makeOutpoint(fundingTxid, 0)
        val firstLoserTxid = ByteArray(32) { 83 } // L
        val secondLoserTxid = ByteArray(32) { 84 } // W
        val finalWinnerTxid = ByteArray(32) { 85 } // X

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, firstLoserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_080,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // First sweep: W beats L, holding P.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(firstLoserTxid), secondLoserTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        // W's own record, needed by the second sweep below.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoserTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_081,
            pOutpoint, 1,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Second sweep: X beats W, still holding the same input.
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(secondLoserTxid), finalWinnerTxid, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        val tombstone = db.documentDao().getPendingInputsByOutpoint(pOutpoint).single()
        assertTrue(tombstone.isSweptTombstone)
        assertTrue(
            "the tombstone must be repointed at the FINAL winner, not the " +
                "intermediate one the second sweep already removed",
            finalWinnerTxid.contentEquals(tombstone.spendingTxid),
        )

        val restarted = newHandler()
        restarted.onChangesetBegin(walletId)
        restarted.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        restarted.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(pOutpoint)
        assertNotNull(coin)
        assertTrue(
            "the final winner's claim must survive both sweeps and the " +
                "funding UTXO's own arrival",
            coin!!.isSpent,
        )
        assertTrue(finalWinnerTxid.contentEquals(coin.supersededByTxid))
    }

    @Test
    fun sharedWinnerDeletedByAnotherWalletsCallbackStillAppliesThisWalletsReleaseToItsOwnTombstones() = runTest {
        // Multi-wallet continuation of the chained-before-funding scenarios
        // above. The row goes with the FIRST callback, so wallet B's callback
        // for the shared winner W arrives after W's row is gone: it must still
        // find B's own tombstones by W's txid, delete a released one (never
        // leaving a freed tombstone) and re-point a held one at X. A's
        // callback leaves them alone: X is in a block B has not recorded.
        val walletB = ByteArray(32) { 9 }
        seedWalletWithAddress(walletId, "yWalletA", xpubFill = 30)
        seedWalletWithAddress(walletB, "yWalletB", xpubFill = 31)

        val fundingTxid = ByteArray(32) { 101 }
        val pA = makeOutpoint(fundingTxid, 0)
        val pB = makeOutpoint(fundingTxid, 1)
        val rB = makeOutpoint(fundingTxid, 2)
        val sharedLoser = ByteArray(32) { 103 } // L
        val sharedWinner = ByteArray(32) { 104 } // W
        val finalWinner = ByteArray(32) { 105 } // X

        // The shared loser L claims one still-unfunded coin of wallet A's
        // and two of wallet B's. Its record arrives through wallet A's
        // round; a pending row carries the wallet of the round that wrote
        // it, so wallet B's two claims are seeded directly in the exact
        // shape B's own round would have written them.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sharedLoser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_090,
            pA + pB + rB, 3,
        )
        handler.onChangesetEnd(walletId, success = true)
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = pB, inputIndex = 1, spendingTxid = sharedLoser,
                spendingTransactionTxid = sharedLoser, walletId = walletB,
            ),
        )
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = rB, inputIndex = 2, spendingTxid = sharedLoser,
                spendingTransactionTxid = sharedLoser, walletId = walletB,
            ),
        )

        // First sweep: W beats L, holding everything (nothing funded,
        // nothing released). A's callback tombstones A's claims and deletes
        // L; B's callback tombstones B's.
        sweepRound(walletId, listOf(sharedLoser), sharedWinner)
        assertNull("L is gone with the first callback", db.transactionDao().getByTxid(sharedLoser))
        sweepRound(walletB, listOf(sharedLoser), sharedWinner)
        for (outpoint in listOf(pA, pB, rB)) {
            val rows = db.documentDao().getPendingInputsByOutpoint(outpoint)
            assertTrue("every claim on ${outpoint.toHex()} is a tombstone held by W", rows.all { it.isSweptTombstone && sharedWinner.contentEquals(it.spendingTxid) })
        }

        // W's own record arrives through A's round, claiming all three
        // outpoints. A's `(pA, W)` tombstone occupies the duplicate-guard
        // key; B's tombstones are B's, so A stages its own ordinary claims
        // on pB and rB.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, sharedWinner, ByteArray(10) { 6 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_091,
            pA + pB + rB, 3,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Second sweep: X beats W. Wallet A's callback runs first, releasing
        // pA and rB (X took only pB) — its own claims on those are deleted,
        // B's tombstones stay as they are until B speaks, and deletes W's row.
        sweepRound(walletId, listOf(sharedWinner), finalWinner, released = listOf(pA, rB))
        assertNull(
            "sanity: wallet A's callback deleted the shared winner row — the premise " +
                "wallet B's callback below has to survive",
            db.transactionDao().getByTxid(sharedWinner),
        )
        assertTrue("A's released claim on pA is gone", db.documentDao().getPendingInputsByOutpoint(pA).isEmpty())
        val heldForB = db.documentDao().getPendingInputsByOutpoint(rB).single()
        assertTrue("B's own hold on rB stands", heldForB.isSweptTombstone)
        assertTrue(walletB.contentEquals(heldForB.walletId))
        assertTrue("under the winner B's own sweep named", sharedWinner.contentEquals(heldForB.spendingTxid))

        // Wallet B's callback arrives after the row is gone, releasing rB
        // and holding pB.
        sweepRound(walletB, listOf(sharedWinner), finalWinner, released = listOf(rB))

        val heldTombstones = db.documentDao().getPendingInputsByOutpoint(pB)
        assertTrue(heldTombstones.isNotEmpty())
        for (tombstone in heldTombstones) {
            assertTrue(tombstone.isSweptTombstone)
            assertTrue(
                "the held tombstones follow the chain to X even though W's row was " +
                    "already deleted by wallet A's callback",
                finalWinner.contentEquals(tombstone.spendingTxid),
            )
        }
        assertTrue(
            "wallet B's release reaches its tombstone even though W's row was " +
                "already deleted by wallet A's callback",
            db.documentDao().getPendingInputsByOutpoint(rB).isEmpty(),
        )

        // The funding TXOs finally arrive, one round per owning wallet.
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yWalletA", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        handler.onChangesetBegin(walletB)
        handler.onWalletChangesetUtxoAdded(
            walletB, fundingTxid, 1, 40_000, "yWalletB", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onWalletChangesetUtxoAdded(
            walletB, fundingTxid, 2, 20_000, "yWalletB", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletB, success = true)

        assertFalse("wallet A's released coin comes back spendable", db.txoDao().getByOutpoint(pA)!!.isSpent)
        val heldCoin = db.txoDao().getByOutpoint(pB)!!
        assertTrue("wallet B's held coin stays spent", heldCoin.isSpent)
        assertTrue(
            "the held coin must be attributed to the final winner, not the deleted W",
            finalWinner.contentEquals(heldCoin.supersededByTxid),
        )
        val releasedCoin = db.txoDao().getByOutpoint(rB)!!
        assertFalse(
            "wallet B's released coin must not resurrect spent under the obsolete winner",
            releasedCoin.isSpent,
        )
        assertNull(releasedCoin.supersededByTxid)
    }

    @Test
    fun anotherWalletsTombstoneHoldsNoCoinAtDrain() = runTest {
        // A sweep holds the coins of its own wallet, however final its winner
        // is. Wallet A recorded a loser spending B's still-unfunded coin, and
        // only A's sweep callback ever ran. B finds the spend by its own scan.
        val walletB = ByteArray(32) { 9 }
        seedWalletWithAddress(walletId, "yWalletA", xpubFill = 30)
        seedWalletWithAddress(walletB, "yWalletB", xpubFill = 31)
        val fundingTxid = ByteArray(32) { 0x61 }
        val coinOfB = makeOutpoint(fundingTxid, 0)
        val loser = ByteArray(32) { 0x62 }
        val winner = ByteArray(32) { 0x63 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, loser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_090,
            coinOfB, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        sweepRound(walletId, listOf(loser), winner, winnerMinedHeight = -1)
        val tombstone = db.documentDao().getPendingInputsByOutpoint(coinOfB).single()
        assertTrue(tombstone.isSweptTombstone && walletId.contentEquals(tombstone.walletId))

        handler.onChangesetBegin(walletB)
        handler.onWalletChangesetUtxoAdded(
            walletB, fundingTxid, 0, 40_000, "yWalletB", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletB, success = true)

        val coin = db.txoDao().getByOutpoint(coinOfB)!!
        assertFalse("A's tombstone says nothing about B's coin", coin.isSpent)
        assertNull(coin.supersededByTxid)
        val left = db.documentDao().getPendingInputsByOutpoint(coinOfB).single()
        assertTrue("and stays A's", left.isSweptTombstone && walletId.contentEquals(left.walletId))
    }

    // ── Outpoint-keyed holds, settled claims, round-scoped passes ─────

    /**
     * Wallet, address, and one funded coin at `fundingTxid:0` (in-block,
     * recorded + delivered in one round). Returns the coin's outpoint.
     */
    private suspend fun seedFundedCoin(fundingTxid: ByteArray, address: String = "yUtxoAddr"): ByteArray {
        seedWalletWithAddress(walletId, address)
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 100_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, address, ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        return makeOutpoint(fundingTxid, 0)
    }

    /** One committed round recording a mempool spend of [inputs] by [txid]. */
    private fun recordMempoolSpend(txid: ByteArray, vararg inputs: ByteArray, context: Int = 0, h: PlatformWalletPersistenceHandler = handler) {
        h.onChangesetBegin(walletId)
        recordTransaction(
            h,
            walletId, txid, ByteArray(10) { 5 }, context, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
            inputs.fold(ByteArray(0)) { acc, op -> acc + op }, inputs.size,
        )
        h.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun aWinnerRecordedInTheSameRoundDoesNotHideTheLosersInputFromTheHold() = runTest {
        // The hold is keyed by OUTPOINT, decoded from the loser's stored
        // bytes, not by which rows still link to the loser. Own coin O is
        // linked to mempool loser L. One round carries the winner's record
        // (IS-locked, spends O) and the sweep of L. Records precede sweeps,
        // so W takes the link first — at `isSpent = 0`, since only a block
        // flips the flag on the record channel — and a hold keyed by
        // `spendingTxid = L` then finds nothing: after a restart the store
        // hands O back as spendable while the winner sits unmined. With the
        // hold keyed by L's decoded inputs, O is stamped whatever it links
        // to, and the link to W is kept.
        val fundingTxid = ByteArray(32) { 0x30 }
        val coin = seedFundedCoin(fundingTxid)
        val loser = ByteArray(32) { 0x31 }
        val winner = ByteArray(32) { 0x32 }
        recordMempoolSpend(loser, coin)
        assertTrue(loser.contentEquals(db.txoDao().getByOutpoint(coin)!!.spendingTxid))

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, winner, ByteArray(10) { 6 }, 1, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_060,
            coin, 1,
        )
        sweep(handler, walletId, listOf(loser), winner, emptyList(), -1)
        handler.onChangesetEnd(walletId, success = true)

        val held = db.txoDao().getByOutpoint(coin)!!
        assertTrue("the coin the winner took is held although its link moved before the sweep", held.isSpent)
        assertTrue(winner.contentEquals(held.supersededByTxid))
        assertTrue("the link to the winner is kept — only a link to the loser is detached", winner.contentEquals(held.spendingTxid))
        assertNull(db.transactionDao().getByTxid(loser))
        assertTrue("and it stays out of the restore set", newHandler().onLoadWalletList().single().utxos.isEmpty())
    }

    @Test
    fun aLoserWithNoStoredBytesStillHoldsTheCoinsLinkedToIt() = runTest {
        // The record-lost fallback: a loser whose row carries no bytes (a
        // stub `utxos_added` wrote, or a record whose data never arrived)
        // cannot name its inputs, so the rows still linked to it and the
        // pending rows still claimed by it are the input set. The coin is
        // held all the same.
        val fundingTxid = ByteArray(32) { 0x33 }
        val coin = seedFundedCoin(fundingTxid)
        val loser = ByteArray(32) { 0x34 }
        val winner = ByteArray(32) { 0x35 }
        db.transactionDao().upsert(TransactionEntity(txid = loser, transactionData = ByteArray(0)))
        db.txoDao().upsert(db.txoDao().getByOutpoint(coin)!!.copy(spendingTxid = loser, spendingInputIndex = 0))

        sweepRound(walletId, listOf(loser), winner)

        val held = db.txoDao().getByOutpoint(coin)!!
        assertTrue(held.isSpent)
        assertNull(held.spendingTxid)
        assertTrue(winner.contentEquals(held.supersededByTxid))
        assertNull(db.transactionDao().getByTxid(loser))
    }

    @Test
    fun aLoserWhoseStoredBytesCannotBeDecodedFailsTheRoundClosed() = runTest {
        // A stored record the decoder rejects fails the round rather than
        // sweeping a loser whose inputs are unknown: the typed key named the
        // row a swept loser, and processing it blind could free the wrong
        // coins. Same verdict as the SQLite store's `apply_sweep` on a bad
        // blob. The round rolls back, so nothing — not even the delete —
        // lands.
        val fundingTxid = ByteArray(32) { 0x36 }
        val coin = seedFundedCoin(fundingTxid)
        val loser = ByteArray(32) { 0x37 }
        val winner = ByteArray(32) { 0x38 }
        recordMempoolSpend(loser, coin)
        recordedInputs.remove(loser.toHex())

        handler.onChangesetBegin(walletId)
        assertEquals(0, sweep(handler, walletId, listOf(loser), winner, emptyList(), 400))
        assertEquals("the round is refused", 1, handler.onChangesetEnd(walletId, success = true))

        assertNotNull("nothing landed: the loser's row survives", db.transactionDao().getByTxid(loser))
        val untouched = db.txoDao().getByOutpoint(coin)!!
        assertFalse(untouched.isSpent)
        assertTrue(loser.contentEquals(untouched.spendingTxid))
    }

    @Test
    fun aReleaseOfACoinItsStoredFinalWinnerSpendsIsRefusedByTheStamp() = runTest {
        // The settled-claim veto by STAMP, on a row with no settled link to
        // veto through. W (IS-locked, stored, spends O) was recorded before
        // O's funding arrived, so its claim was a pending row; the sweep of
        // L tombstoned L's claim to W, and O's arrival drained the
        // tombstone into a stamp — unlinked, because a drain never mints a
        // link, and W's own ordinary claim went with the drain. A later
        // conflicting mempool L2 adopts the link; L3 IS-locks L2's other
        // input and sweeps L2 with O in its released set — upstream's live
        // view has no record claiming O. The stored W is a network-final
        // claim on O, so the release is refused; without the stamp veto the
        // hold pass would detach L2 and the release would flip a provably
        // consumed coin unspent.
        seedWalletWithAddress(walletId, "yUtxoAddr")
        val fundingTxid = ByteArray(32) { 0x39 }
        val coin = makeOutpoint(fundingTxid, 0)
        val other = makeOutpoint(ByteArray(32) { 0x3A }, 0)
        val loser = ByteArray(32) { 0x3B }
        val winner = ByteArray(32) { 0x3C }
        val laterLoser = ByteArray(32) { 0x3D }
        val finalWinner = ByteArray(32) { 0x3E }
        recordMempoolSpend(loser, coin)
        recordMempoolSpend(winner, coin, context = 1)
        sweepRound(walletId, listOf(loser), winner, winnerMinedHeight = -1)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        val held = db.txoDao().getByOutpoint(coin)!!
        assertTrue("sanity: held by the stamp, unlinked", held.isSpent && held.spendingTxid == null)
        assertTrue(winner.contentEquals(held.supersededByTxid))

        // A conflicting mempool spend adopts the link; the hold is the stamp.
        recordMempoolSpend(laterLoser, coin, other)
        val adopted = db.txoDao().getByOutpoint(coin)!!
        assertTrue(laterLoser.contentEquals(adopted.spendingTxid))
        assertTrue("adoption keeps the flag and the stamp", adopted.isSpent)
        assertTrue(winner.contentEquals(adopted.supersededByTxid))

        sweepRound(walletId, listOf(laterLoser), finalWinner, released = listOf(coin), winnerMinedHeight = -1)

        val stillHeld = db.txoDao().getByOutpoint(coin)!!
        assertTrue("a release of a coin a stored final winner spends is refused", stillHeld.isSpent)
        assertTrue(winner.contentEquals(stillHeld.supersededByTxid))
        assertNull("the dead link is detached all the same", stillHeld.spendingTxid)
        assertTrue(newHandler().onLoadWalletList().single().utxos.isEmpty())
    }

    @Test
    fun aStampNamingAFinalTransactionThatDoesNotSpendTheCoinDoesNotVeto() = runTest {
        // The stamp alone is not proof the winner took the coin: a hold
        // stamps the winner on EVERY non-released input of a loser, and an
        // input can be unreleased because a different surviving record
        // claims it. So the veto reads the stamped winner's stored bytes —
        // as the SQLite store's claim scan reads every claimant's inputs —
        // and vetoes only when they spend the coin. Here W (IS-locked,
        // stored) spends only P; O was held under W's stamp because own
        // record R also claimed it; when R is swept with O released, W's
        // stamp must not strand O.
        val fundingTxid = ByteArray(32) { 0x40 }
        val coin = seedFundedCoin(fundingTxid)
        val p = makeOutpoint(ByteArray(32) { 0x41 }, 0)
        val loser = ByteArray(32) { 0x42 }
        val rival = ByteArray(32) { 0x43 }
        val winner = ByteArray(32) { 0x44 }
        val laterWinner = ByteArray(32) { 0x45 }
        recordMempoolSpend(loser, coin, p)
        recordMempoolSpend(rival, coin)
        recordMempoolSpend(winner, p, context = 1)
        // W beats L on P; O is not released because R still claims it.
        sweepRound(walletId, listOf(loser), winner, winnerMinedHeight = -1)
        val held = db.txoDao().getByOutpoint(coin)!!
        assertTrue("sanity: held under W's stamp, linked to R", held.isSpent)
        assertTrue(winner.contentEquals(held.supersededByTxid))
        assertTrue(rival.contentEquals(held.spendingTxid))

        // R is beaten in turn and O comes free.
        sweepRound(walletId, listOf(rival), laterWinner, released = listOf(coin), winnerMinedHeight = -1)

        val freed = db.txoDao().getByOutpoint(coin)!!
        assertFalse("W never spent O, so its stamp does not veto the release", freed.isSpent)
        assertNull(freed.supersededByTxid)
        assertNull(freed.spendingTxid)
    }

    @Test
    fun aConflictingMempoolSpentEmitDoesNotLowerAHealedSpendFlag() = runTest {
        // `isSpent` is monotonic on the `utxos_spent` channel. O is linked
        // to asset-lock funding tx F stuck at mempool context and was
        // healed to `isSpent = 1` (the SPV-miss case). A conflicting mempool
        // spend N arrives via `utxos_spent`: F is not settled, so N takes
        // the link — but the flag must not be re-answered from N's context.
        // Before the fix it was, O re-entered the restore set, and the
        // asset-lock heal was no longer consulted because the link was N's.
        val fundingTxid = ByteArray(32) { 0x46 }
        val coin = seedFundedCoin(fundingTxid)
        val lockTx = ByteArray(32) { 0x47 }
        val conflicting = ByteArray(32) { 0x48 }
        recordMempoolSpend(lockTx, coin)
        db.txoDao().markSpentBySpendingTxid(lockTx, java.util.Date())
        assertTrue("sanity: healed", db.txoDao().getByOutpoint(coin)!!.isSpent)
        db.transactionDao().upsert(TransactionEntity(txid = conflicting, transactionData = ByteArray(10) { 9 }))

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoSpent(walletId, fundingTxid, 0, conflicting)
        handler.onChangesetEnd(walletId, success = true)

        val row = db.txoDao().getByOutpoint(coin)!!
        assertTrue("a mempool usurper never lowers the flag", row.isSpent)
        assertTrue("though it takes the link from a mempool spender", conflicting.contentEquals(row.spendingTxid))
    }

    @Test
    fun aTombstoneWhoseFundingArrivesInTheFinalizingRoundDrainsBeforeTheCollector() = runTest {
        // The collector runs once per round, at the END — after every
        // account slice and every sweep. A tombstone T (O → W, mined 400)
        // survives from an earlier round; the chainlock already covers 400.
        // A later round folds a backward rescan delivering O together with
        // the synced height that completes the boundary. Collecting at the
        // header would delete T before the drain could move its hold onto
        // O, and O would land unspent although W provably consumed it.
        seedWalletWithAddress(walletId, "yFundAddr")
        chainLockHeightRound(handler, 10_000)
        val fundingTxid = ByteArray(32) { 0x49 }
        val coin = makeOutpoint(fundingTxid, 0)
        val loser = ByteArray(32) { 0x4A }
        val winner = ByteArray(32) { 0x4B }
        seedSweptTombstone(coin, loser, winner, winnerMinedHeight = 400)

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId, hasSyncedHeight = true, syncedHeight = 400, hasBalance = false,
            confirmedDelta = 0, unconfirmedDelta = 0, immatureDelta = 0, lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(84) { 9 },
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        val drained = db.txoDao().getByOutpoint(coin)!!
        assertTrue("the funding delivery drained the tombstone before anything collected it", drained.isSpent)
        assertTrue(winner.contentEquals(drained.supersededByTxid))
        assertTrue(db.documentDao().getPendingInputsByOutpoint(coin).isEmpty())
    }

    @Test
    fun theCoSweptSetSpansEveryBatchOfTheRound() = runTest {
        // One round carries two batches: {P by W1} then {C by W2}, where
        // child C's pending row names P:0. Evaluated per batch, the second
        // batch does not know P is swept and tombstones the claim to W2 —
        // a hold on a dead parent's output that wedges P's chainlocked
        // reinstatement. Evaluated against the union of the round's txids,
        // the claim is deleted.
        seedWalletWithAddress(walletId, "yFundAddr")
        val parent = ByteArray(32) { 0x4C }
        val child = ByteArray(32) { 0x4D }
        val w1 = ByteArray(32) { 0x4E }
        val w2 = ByteArray(32) { 0x4F }
        val parentOutput = makeOutpoint(parent, 0)
        recordMempoolSpend(parent, makeOutpoint(ByteArray(32) { 0x50 }, 0))
        recordMempoolSpend(child, parentOutput)
        assertEquals(1, db.documentDao().getPendingInputsByOutpoint(parentOutput).size)

        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(parent), w1, emptyList(), 400)
        sweep(handler, walletId, listOf(child), w2, emptyList(), 400)
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(
            "the child's claim on the co-swept parent's output is deleted, not tombstoned",
            db.documentDao().getPendingInputsByOutpoint(parentOutput).isEmpty(),
        )
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, parent, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertFalse("the reinstated parent's output lands spendable", db.txoDao().getByOutpoint(parentOutput)!!.isSpent)
    }

    @Test
    fun aReleaseNamingAnOutputOfACoSweptParentDeletesItRatherThanFreeingIt() = runTest {
        // A released outpoint whose funding transaction is swept in this
        // round is deleted whatever its shape: a coin created by a dead
        // transaction cannot be unspent, only gone. P's output materialised
        // (P's own record never did — a stub row carries it); C spends it;
        // the round sweeps both and a release names P:0.
        seedWalletWithAddress(walletId, "yFundAddr")
        val parent = ByteArray(32) { 0x51 }
        val child = ByteArray(32) { 0x52 }
        val winner = ByteArray(32) { 0x53 }
        val parentOutput = makeOutpoint(parent, 0)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, parent, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            0, false, false, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        recordMempoolSpend(child, parentOutput)
        assertTrue(child.contentEquals(db.txoDao().getByOutpoint(parentOutput)!!.spendingTxid))

        sweepRound(walletId, listOf(parent, child), winner, released = listOf(parentOutput))

        assertNull("a dead parent's output is deleted, never freed", db.txoDao().getByOutpoint(parentOutput))
        assertNull(db.transactionDao().getByTxid(parent))
        assertNull(db.transactionDao().getByTxid(child))
    }

    @Test
    fun aDrainedTombstoneStampsWithoutLinkingSoALaterReleaseCanFreeTheCoin() = runTest {
        // A drained tombstone STAMPS, it never mints a spender link — even
        // when the winner's own row exists. An input can be unreleased
        // because another live record claims it, not because the winner
        // took it; a link to W would make the coin non-releasable when that
        // record is swept in turn with O released. Own L (spends O + P) and
        // own R (spends O + Q); W (spends P only) sweeps L; O is not
        // released (R claims it). O's funding arrives: the tombstone drains
        // into a stamp, unlinked. W2 sweeps R with O released: O comes free.
        seedWalletWithAddress(walletId, "yFundAddr")
        val fundingTxid = ByteArray(32) { 0x54 }
        val coin = makeOutpoint(fundingTxid, 0)
        val p = makeOutpoint(ByteArray(32) { 0x55 }, 0)
        val q = makeOutpoint(ByteArray(32) { 0x56 }, 0)
        val loser = ByteArray(32) { 0x57 }
        val rival = ByteArray(32) { 0x58 }
        val winner = ByteArray(32) { 0x59 }
        val laterWinner = ByteArray(32) { 0x5A }
        recordMempoolSpend(loser, coin, p)
        recordMempoolSpend(rival, coin, q)
        recordMempoolSpend(winner, p, context = 1)
        sweepRound(walletId, listOf(loser), winner, winnerMinedHeight = -1)
        assertTrue(db.documentDao().getPendingInputsByOutpoint(coin).any { it.isSweptTombstone })

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)
        val drained = db.txoDao().getByOutpoint(coin)!!
        assertTrue(drained.isSpent)
        assertTrue(winner.contentEquals(drained.supersededByTxid))
        assertNull("the drain stamps; it does not link the winner", drained.spendingTxid)
        assertNull(drained.spendingInputIndex)

        sweepRound(walletId, listOf(rival), laterWinner, released = listOf(coin), winnerMinedHeight = -1)
        val freed = db.txoDao().getByOutpoint(coin)!!
        assertFalse("a stamped, unlinked coin is exactly what a release can free", freed.isSpent)
        assertNull(freed.supersededByTxid)
    }

    @Test
    fun aSecondWalletRecordingTheSameSpendGetsItsOwnPendingRow() = runTest {
        // Pending rows are per (outpoint, spendingTxid, walletId). Sweep
        // holds and releases are decided per wallet, so a second wallet
        // recording the same spend of a not-yet-materialised coin must get
        // its own row — with one shared row, the first wallet's release or
        // collector could erase the only hold the second was entitled to
        // keep.
        val walletB = ByteArray(32) { 9 }
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistWalletMetadata(walletB, testnet, groupId, 0)
        val coin = makeOutpoint(ByteArray(32) { 0x5B }, 0)
        val spender = ByteArray(32) { 0x5C }
        for (wallet in listOf(walletId, walletB)) {
            handler.onChangesetBegin(wallet)
            recordTransaction(
                handler,
                wallet, spender, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
                0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
                coin, 1,
            )
            handler.onChangesetEnd(wallet, success = true)
        }
        val rows = db.documentDao().getPendingInputsByOutpoint(coin)
        assertEquals(2, rows.size)
        assertEquals(
            setOf(walletId.toHex(), walletB.toHex()),
            rows.map { it.walletId.toHex() }.toSet(),
        )
        // And a re-emit for the same wallet is still deduplicated.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, spender, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -50_000, 0, false, "", 1_700_000_050,
            coin, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(2, db.documentDao().getPendingInputsByOutpoint(coin).size)
    }

    @Test
    fun aRefusedClaimDoesNotEraseAnotherWalletsTombstoneOnTheOutpoint() = runTest {
        // The found-TXO branch of the record channel prunes pending rows on
        // the outpoint. When the arriving record's claim is REFUSED (a
        // settled spender keeps the link), only that record's own rows are
        // stale; another wallet's tombstone on the outpoint is that
        // wallet's hold and not this record's to erase. When the claim is
        // accepted, only this wallet's ordinary rows go.
        val walletB = ByteArray(32) { 9 }
        val fundingTxid = ByteArray(32) { 0x5D }
        val coin = seedFundedCoin(fundingTxid)
        handler.onPersistWalletMetadata(walletB, testnet, groupId, 0)
        val settled = ByteArray(32) { 0x5E }
        val usurper = ByteArray(32) { 0x5F }
        val someWinner = ByteArray(32) { 0x60 }
        recordMempoolSpend(settled, coin, context = 1)
        db.documentDao().upsertPendingInput(
            PendingInputEntity(
                outpoint = coin, inputIndex = 0, spendingTxid = someWinner,
                spendingTransactionTxid = null, walletId = walletB, isSweptTombstone = true,
            ),
        )

        recordMempoolSpend(usurper, coin)

        val row = db.txoDao().getByOutpoint(coin)!!
        assertTrue("sanity: the settled spender kept its link", settled.contentEquals(row.spendingTxid))
        val survivor = db.documentDao().getPendingInputsByOutpoint(coin).single()
        assertTrue("wallet B's tombstone survives a refused claim", survivor.isSweptTombstone)
        assertTrue(walletB.contentEquals(survivor.walletId))
    }

    @Test
    fun aBatchSweepingMoreLosersThanSqliteCanBindStillCommits() = runTest {
        // The loser side of the arity discipline: every per-batch statement
        // is a chunked `IN (:chunk)` form, so a batch of more losers than
        // SQLite can bind in one statement still commits. The count is past
        // the host's own ceiling (32766) for the same reason
        // aSweepReleasingMoreOutpointsThanSqliteCanBindStillCommits gives:
        // what is pinned is that the arity does not grow with the batch.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val count = 33_000
        val losers = (0 until count).map { i ->
            ByteArray(32).also { it[0] = (i and 0xFF).toByte(); it[1] = (i shr 8).toByte(); it[2] = 0x7E }
        }
        // Stub rows (no bytes — nothing to decode), seeded in one SQL
        // transaction; every one is a loser this batch names.
        val raw = db.openHelper.writableDatabase
        raw.beginTransaction()
        try {
            val insert = raw.compileStatement(
                "INSERT INTO transactions (txid, transactionData, context, blockHeight, " +
                    "blockTimestamp, blockPosition, hasBlockPosition, direction, transactionType, " +
                    "transactionTypeKind, netAmount, label, firstSeen, createdAt, lastUpdated) " +
                    "VALUES (?, x'', 0, 0, 0, 0, 0, 0, 'Standard', 0, 0, '', 0, 0, 0)",
            )
            for (loser in losers) {
                insert.bindBlob(1, loser)
                insert.executeInsert()
            }
            raw.setTransactionSuccessful()
        } finally {
            raw.endTransaction()
        }
        assertEquals(count.toLong(), db.transactionDao().count().first())
        val winner = ByteArray(32) { 0x7C }

        sweepRound(walletId, losers, winner)

        assertEquals("every loser's row is gone", 0L, db.transactionDao().count().first())
    }

    @Test
    fun aSweepBatchWhosePackedLengthDisagreesWithItsCountFailsTheRound() = runTest {
        // The trampoline ships txids and released outpoints as flat arrays
        // plus counts; a descriptor or packing drift must fail the round,
        // never silently truncate a sweep.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onChangesetBegin(walletId)
        val code = handler.onWalletChangesetTransactionsSwept(
            walletId, ByteArray(31), 1, ByteArray(32) { 3 }, ByteArray(0), 0, true, 400,
        )
        assertTrue("a malformed batch is refused at the callback", code != 0)
        handler.onChangesetEnd(walletId, success = false)
    }

    @Test
    fun loadWalletListRestoresCoreAddressPoolsBeyondGapWindow() = runTest {
        // prior-2 regression: the persisted Core address pools must come
        // back on the restore row so every restored address maps to its
        // derivation path — including addresses PAST the gap-limit window
        // (`DEFAULT_GAP_LIMIT` = 20) that `ManagedWalletInfo::from_wallet`
        // pre-derives. Without this, a restored UTXO on an out-of-window
        // address has no derivation-path mapping and the wallet cannot
        // sign a core-to-core spend after a cold restart. Mirror of the
        // Swift `buildCoreAddressPoolBuffer` round-trip.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val account = db.accountDao().observeByWallet(walletId).first().single()

        // An external (pool tag 0) address well beyond the gap window,
        // used and carrying a balance + a full derivation path + pubkey.
        val pubkey = ByteArray(33) { 4 }
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletId,
                address = "yFarAddr",
                publicKey = pubkey,
                poolTypeTag = 0,
                addressIndex = 100,
                derivationPath = "m/44'/1'/0'/0/100",
                isUsed = true,
                balance = 12_345,
                accountId = account.id,
            ),
        )
        // A second, unused internal (pool tag 1) address — proves grouping
        // by pool type emits a distinct pool for the change chain.
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletId,
                address = "yChangeAddr",
                publicKey = ByteArray(0),
                poolTypeTag = 1,
                addressIndex = 3,
                derivationPath = "m/44'/1'/0'/1/3",
                isUsed = false,
                accountId = account.id,
            ),
        )

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        val pools = list[0].coreAddressPools
        // One pool per (account, poolType) group, ascending tag order.
        assertEquals(2, pools.size)

        val external = pools[0]
        assertEquals(0.toByte(), external.poolTypeTag)
        // The pool routes via the account tuple (xpub omitted — the loader
        // ignores it on this path).
        assertEquals(0.toByte(), external.account.typeTag)
        assertEquals(0, external.account.index)
        assertEquals(0, external.account.accountXpubBytes.size)
        assertEquals(1, external.addresses.size)
        val far = external.addresses[0]
        assertEquals("yFarAddr", far.addressBase58)
        // The out-of-window address keeps its derivation path — the whole
        // point of the fix.
        assertEquals("m/44'/1'/0'/0/100", far.derivationPath)
        assertEquals(100, far.addressIndex)
        assertTrue(far.isUsed)
        assertTrue(pubkey.contentEquals(far.publicKey))
        assertEquals(0.toByte(), far.poolTypeTag)

        val internal = pools[1]
        assertEquals(1.toByte(), internal.poolTypeTag)
        assertEquals(1, internal.addresses.size)
        val change = internal.addresses[0]
        assertEquals("yChangeAddr", change.addressBase58)
        assertEquals("m/44'/1'/0'/1/3", change.derivationPath)
        assertEquals(3, change.addressIndex)
        assertFalse(change.isUsed)
        // No pubkey persisted → empty (Rust derives has_public_key = false).
        assertEquals(0, change.publicKey.size)
    }

    @Test
    fun loadWalletListRoundTripsIdentityKeysWithContractBounds() = runTest {
        // Signing-critical restore path: a cold-started wallet must get its
        // identities and public keys back exactly as persisted — keyId,
        // repr(u8) discriminants, key bytes, and the (kind, id, docType)
        // contract-bounds triple (kind 2 = SingleContractDocumentType).
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val identityId = ByteArray(32) { 12 }
        seedIdentity(identityId)
        val pubkey = ByteArray(33) { 7 }
        val boundsId = ByteArray(32) { 21 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId = walletId,
            identityId = identityId,
            keyId = 4,
            purpose = 1,
            securityLevel = 2,
            keyType = 0,
            readOnly = true,
            disabledAtIsSome = false,
            disabledAt = 0,
            publicKeyData = pubkey,
            publicKeyHash = ByteArray(20),
            walletIdIsSome = true,
            keyWalletId = walletId,
            derivationIndicesIsSome = false,
            identityIndex = 0,
            keyIndex = 0,
            contractBoundsKind = 2,
            contractBoundsId = boundsId,
            contractBoundsDocumentType = "contactRequest",
        )
        handler.onChangesetEnd(walletId, success = true)

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        assertEquals(1, list[0].identities.size)
        val identity = list[0].identities[0]
        assertTrue(identityId.contentEquals(identity.identityId))
        assertEquals(1, identity.keys.size)
        val key = identity.keys[0]
        assertEquals(4, key.keyId)
        assertEquals(0.toByte(), key.keyType)
        assertEquals(1.toByte(), key.purpose)
        assertEquals(2.toByte(), key.securityLevel)
        assertTrue(key.readOnly)
        assertTrue(pubkey.contentEquals(key.data))
        assertEquals(2.toByte(), key.contractBoundsKind)
        assertTrue(boundsId.contentEquals(key.contractBoundsId))
        assertEquals("contactRequest", key.contractBoundsDocumentType)
    }

    /** A wallet, one account and one identity: what `onLoadWalletList` needs to restore keys. */
    private suspend fun seedWalletWithIdentity(identityId: ByteArray) {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
        seedIdentity(identityId)
    }

    /** Twin of Swift's `IdentityKeyDisabledRestoreTests`. */
    @Test
    fun shouldRestoreADisabledKeyWithItsTimestampAndAnActiveKeyWithout() = runTest {
        val identityId = ByteArray(32) { 12 }
        seedWalletWithIdentity(identityId)

        // Key 3 is disabled at 0: a time like any other, not "never disabled".
        val disabledAt = mapOf(1 to 1_700_000_000_000L, 2 to null, 3 to 0L)
        handler.onChangesetBegin(walletId)
        for ((keyId, time) in disabledAt) {
            handler.onPersistIdentityKeyUpsert(
                walletId = walletId,
                identityId = identityId,
                keyId = keyId,
                purpose = 0,
                securityLevel = 2,
                keyType = 0,
                readOnly = false,
                disabledAtIsSome = time != null,
                disabledAt = time ?: 0L,
                publicKeyData = ByteArray(33) { (keyId + 7).toByte() },
                publicKeyHash = ByteArray(20),
                walletIdIsSome = true,
                keyWalletId = walletId,
                derivationIndicesIsSome = false,
                identityIndex = 0,
                keyIndex = 0,
                contractBoundsKind = 0,
                contractBoundsId = ByteArray(32),
                contractBoundsDocumentType = null,
            )
        }
        handler.onChangesetEnd(walletId, success = true)

        val keys = handler.onLoadWalletList().single().identities.single().keys
        assertEquals(disabledAt.keys.toList(), keys.map { it.keyId })
        assertEquals(disabledAt.values.toList(), keys.map { key -> key.disabledAt.takeIf { key.disabledAtIsSome } })
        assertEquals("not disabled: no time either", 0L, keys[1].disabledAt)
    }

    @Test
    fun shouldRestoreContractGroupBoundKeyAsKindThree() = runTest {
        // Kind 3 (ContractGroup) carries the contract group id and no document
        // type. The id and docType columns alone read back as kind 1, so the
        // stored kind has to survive the round trip.
        val identityId = ByteArray(32) { 12 }
        seedWalletWithIdentity(identityId)
        val contractGroupId = ByteArray(32) { 33 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId = walletId,
            identityId = identityId,
            keyId = 5,
            purpose = 0,
            securityLevel = 2,
            keyType = 0,
            readOnly = false,
            disabledAtIsSome = false,
            disabledAt = 0,
            publicKeyData = ByteArray(33) { 7 },
            publicKeyHash = ByteArray(20),
            walletIdIsSome = true,
            keyWalletId = walletId,
            derivationIndicesIsSome = false,
            identityIndex = 0,
            keyIndex = 0,
            contractBoundsKind = 3,
            contractBoundsId = contractGroupId,
            contractBoundsDocumentType = null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), 5)
        assertNotNull(row)
        assertEquals(3, row!!.contractBoundsKind)
        assertNull(row.contractBoundsDocumentTypeName)

        val key = handler.onLoadWalletList()[0].identities[0].keys.single()
        assertEquals(5, key.keyId)
        assertEquals(3.toByte(), key.contractBoundsKind)
        assertTrue(contractGroupId.contentEquals(key.contractBoundsId))
        assertNull(key.contractBoundsDocumentType)
    }

    @Test
    fun shouldStoreTheContractBoundsKindTheNativeRowCarries() = runTest {
        val identityId = ByteArray(32) { 12 }
        seedWalletWithIdentity(identityId)
        val boundsId = ByteArray(32) { 21 }

        // (keyId = kind, docType): one key per kind the native side emits.
        val rows = listOf(0 to null, 1 to null, 2 to "contactRequest", 3 to null)
        handler.onChangesetBegin(walletId)
        for ((kind, docType) in rows) {
            handler.onPersistIdentityKeyUpsert(
                walletId = walletId,
                identityId = identityId,
                keyId = kind,
                purpose = 0,
                securityLevel = 2,
                keyType = 0,
                readOnly = false,
                disabledAtIsSome = false,
                disabledAt = 0,
                publicKeyData = ByteArray(33) { (kind + 7).toByte() },
                publicKeyHash = ByteArray(20),
                walletIdIsSome = true,
                keyWalletId = walletId,
                derivationIndicesIsSome = false,
                identityIndex = 0,
                keyIndex = 0,
                contractBoundsKind = kind.toByte(),
                contractBoundsId = if (kind == 0) ByteArray(32) else boundsId,
                contractBoundsDocumentType = docType,
            )
        }
        handler.onChangesetEnd(walletId, success = true)

        for ((kind, _) in rows) {
            val row = db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), kind)
            assertEquals(kind, row!!.contractBoundsKind)
        }
        val keys = handler.onLoadWalletList()[0].identities[0].keys
        assertEquals(listOf(0, 1, 2, 3), keys.map { it.contractBoundsKind.toInt() })
        assertEquals(0, keys[0].contractBoundsId.size)
        (1..3).forEach { assertTrue(boundsId.contentEquals(keys[it].contractBoundsId)) }
        assertEquals(
            listOf(null, null, "contactRequest", null),
            keys.map { it.contractBoundsDocumentType },
        )
    }

    @Test
    fun shouldInferContractBoundsKindForLegacyRowsWithNoStoredKind() = runTest {
        // Rows written before schema 13 have a NULL kind: the restore keeps
        // inferring it from the blob and the document type name.
        val identityId = ByteArray(32) { 12 }
        seedWalletWithIdentity(identityId)
        val boundsId = ByteArray(32) { 21 }

        fun legacyRow(keyId: Int, bounds: ByteArray?, docType: String?) = PublicKeyEntity(
            keyId = keyId,
            purpose = "1",
            securityLevel = "3",
            keyType = "0",
            publicKeyData = ByteArray(33) { (keyId + 7).toByte() },
            contractBoundsData = bounds?.let { contractBoundsIdToJson(it) },
            contractBoundsDocumentTypeName = docType,
            contractBoundsKind = null,
            identityId = identityId.toBase58String(),
            identityIdData = identityId,
        )
        db.publicKeyDao().insert(legacyRow(0, null, null))
        db.publicKeyDao().insert(legacyRow(1, boundsId, null))
        db.publicKeyDao().insert(legacyRow(2, boundsId, "contactRequest"))

        val keys = handler.onLoadWalletList()[0].identities[0].keys
        assertEquals(listOf(0, 1, 2), keys.map { it.contractBoundsKind.toInt() })
        assertEquals(0, keys[0].contractBoundsId.size)
        assertTrue(boundsId.contentEquals(keys[1].contractBoundsId))
        assertTrue(boundsId.contentEquals(keys[2].contractBoundsId))
        assertEquals(
            listOf(null, null, "contactRequest"),
            keys.map { it.contractBoundsDocumentType },
        )
    }

    @Test
    fun shouldRestoreUnknownOrZeroStoredKindsAsUnboundedAndDemoteKindTwoWithoutADocType() = runTest {
        // The stored kind decides. A kind this build does not know (a
        // variant a later build persisted) or a stored 0 next to a stale
        // blob restores unbounded, the fallback the Swift restore path
        // applies too, instead of asserting a SingleContract bound the key
        // never had. A stored kind 2 whose document type is missing or
        // empty demotes to 1, as the Rust loader does.
        val identityId = ByteArray(32) { 12 }
        seedWalletWithIdentity(identityId)
        val boundsId = ByteArray(32) { 21 }

        fun row(keyId: Int, docType: String?, kind: Int) = PublicKeyEntity(
            keyId = keyId,
            purpose = "0",
            securityLevel = "2",
            keyType = "0",
            publicKeyData = ByteArray(33) { (keyId + 7).toByte() },
            contractBoundsData = contractBoundsIdToJson(boundsId),
            contractBoundsDocumentTypeName = docType,
            contractBoundsKind = kind,
            identityId = identityId.toBase58String(),
            identityIdData = identityId,
        )
        db.publicKeyDao().insert(row(0, docType = null, kind = 0))
        db.publicKeyDao().insert(row(1, docType = null, kind = 4))
        db.publicKeyDao().insert(row(2, docType = "", kind = 2))
        db.publicKeyDao().insert(row(3, docType = null, kind = 2))
        db.publicKeyDao().insert(row(4, docType = "contactRequest", kind = 2))

        val keys = handler.onLoadWalletList()[0].identities[0].keys
        assertEquals(listOf(0, 0, 1, 1, 2), keys.map { it.contractBoundsKind.toInt() })
        assertEquals(0, keys[0].contractBoundsId.size)
        assertEquals(0, keys[1].contractBoundsId.size)
        (2..4).forEach { assertTrue(boundsId.contentEquals(keys[it].contractBoundsId)) }
        assertEquals(
            listOf(null, null, null, null, "contactRequest"),
            keys.map { it.contractBoundsDocumentType },
        )
    }

    // ── DashPay contacts: upsert metadata, ignore delta, restore ──────

    /** Persist one incoming contact row for [senderId] owned by [ownerId]. */
    private suspend fun persistIncomingContact(ownerId: ByteArray, senderId: ByteArray) {
        handler.onChangesetBegin(walletId)
        handler.onPersistContactUpsert(
            walletId = walletId,
            ownerId = ownerId,
            contactId = senderId,
            isOutgoing = false,
            senderKeyIndex = 2,
            recipientKeyIndex = 3,
            accountReference = 4,
            encryptedPublicKey = ByteArray(96) { 5 },
            encryptedAccountLabel = ByteArray(3) { 6 },
            autoAcceptProof = null,
            coreHeightCreatedAt = 100_000,
            createdAt = 1_700_000_000_000,
            paymentChannelBroken = true,
            alias = "ally",
            note = "a note",
            isHidden = true,
            contactAccountLabel = "Main wallet",
            acceptedAccounts = intArrayOf(0, 7),
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun contactUpsertPersistsEstablishedRowMetadata() = runTest {
        // The contactInfo / DIP-15 metadata block added by upstream #3841
        // must land in Room — dropping it here would wipe alias/note/hidden
        // (and the broken-channel flag) on Android relative to Swift.
        val ownerId = ByteArray(32) { 15 }
        val senderId = ByteArray(32) { 16 }
        seedIdentity(ownerId)
        persistIncomingContact(ownerId, senderId)

        val rows = db.dashpayDao().getContactRequestsByOwner(ownerId)
        assertEquals(1, rows.size)
        val row = rows[0]
        assertTrue(row.paymentChannelBroken)
        assertEquals("ally", row.contactAlias)
        assertEquals("a note", row.contactNote)
        assertTrue(row.contactHidden)
        assertEquals("Main wallet", row.contactAccountLabel)
        assertTrue(
            intArrayOf(0, 7).contentEquals(decodeAcceptedAccounts(row.contactAcceptedAccounts)),
        )
    }

    @Test
    fun contactIgnoreDeltaDropsIncomingRowAndRoundTripsIgnoredSender() = runTest {
        // Ignore (isIgnored=true): the sender's incoming row goes and a
        // durable ignored-sender row appears; un-ignore deletes it again.
        val ownerId = ByteArray(32) { 17 }
        val senderId = ByteArray(32) { 18 }
        seedIdentity(ownerId)
        persistIncomingContact(ownerId, senderId)

        handler.onChangesetBegin(walletId)
        assertEquals(0, handler.onPersistContactIgnored(walletId, ownerId, senderId, true))
        handler.onChangesetEnd(walletId, success = true)

        assertTrue(db.dashpayDao().getContactRequestsByOwner(ownerId).isEmpty())
        val ignored = db.dashpayDao().getIgnoredSendersByOwner(ownerId)
        assertEquals(1, ignored.size)
        assertTrue(senderId.contentEquals(ignored[0].ignoredSenderId))
        assertEquals(testnet, ignored[0].networkRaw)

        handler.onChangesetBegin(walletId)
        assertEquals(0, handler.onPersistContactIgnored(walletId, ownerId, senderId, false))
        handler.onChangesetEnd(walletId, success = true)
        assertTrue(db.dashpayDao().getIgnoredSendersByOwner(ownerId).isEmpty())
    }

    @Test
    fun loadWalletListRoundTripsContactsAndIgnoredSenders() = runTest {
        // Relaunch-durability: the restore rows must carry the contact
        // (with its metadata) and the ignored-sender id back to Rust, or
        // contact metadata is wiped and ignored senders resurface after
        // every cold start.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val ownerId = ByteArray(32) { 19 }
        val contactId = ByteArray(32) { 20 }
        val mutedId = ByteArray(32) { 21 }
        seedIdentity(ownerId)
        persistIncomingContact(ownerId, contactId)
        handler.onChangesetBegin(walletId)
        handler.onPersistContactIgnored(walletId, ownerId, mutedId, true)
        handler.onChangesetEnd(walletId, success = true)

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        assertEquals(1, list[0].identities.size)
        val identity = list[0].identities[0]

        assertEquals(1, identity.contacts.size)
        val contact = identity.contacts[0]
        assertTrue(ownerId.contentEquals(contact.ownerIdentityId))
        assertTrue(contactId.contentEquals(contact.contactIdentityId))
        assertFalse(contact.isOutgoing)
        assertEquals(2, contact.senderKeyIndex)
        assertEquals(3, contact.recipientKeyIndex)
        assertEquals(4, contact.accountReference)
        assertTrue(ByteArray(96) { 5 }.contentEquals(contact.encryptedPublicKey))
        assertTrue(ByteArray(3) { 6 }.contentEquals(contact.encryptedAccountLabel!!))
        assertNull(contact.autoAcceptProof)
        assertEquals(100_000, contact.coreHeightCreatedAt)
        assertEquals(1_700_000_000_000, contact.createdAtMillis)
        assertTrue(contact.paymentChannelBroken)
        assertEquals("ally", contact.alias)
        assertEquals("a note", contact.note)
        assertTrue(contact.isHidden)
        assertEquals("Main wallet", contact.contactAccountLabel)
        assertTrue(intArrayOf(0, 7).contentEquals(contact.acceptedAccounts))

        assertEquals(1, identity.ignoredSenders.size)
        assertTrue(mutedId.contentEquals(identity.ignoredSenders[0]))
    }

    /**
     * dashpay/platform#4302: the outbound-account marker
     * (`EstablishedContact::external_account_reference`) must round-trip,
     * or every cold start rebuilds the outbound account. `false` stores
     * NULL and restores as absent; `true` stores the value and restores it.
     */
    @Test
    fun contactUpsertRoundTripsTheExternalAccountReference() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val ownerId = ByteArray(32) { 23 }
        val contactId = ByteArray(32) { 24 }
        seedIdentity(ownerId)

        // Absent marker (the default trailing arguments).
        persistIncomingContact(ownerId, contactId)
        val before = handler.onLoadWalletList().single().identities.single().contacts.single()
        assertFalse(before.hasExternalAccountReference)
        assertEquals(0, before.externalAccountReference)
        assertNull(db.dashpayDao().getContactRequestsByOwner(ownerId).single().externalAccountReference)

        // Stamped marker.
        handler.onChangesetBegin(walletId)
        handler.onPersistContactUpsert(
            walletId = walletId,
            ownerId = ownerId,
            contactId = contactId,
            isOutgoing = false,
            senderKeyIndex = 2,
            recipientKeyIndex = 3,
            accountReference = 4,
            encryptedPublicKey = ByteArray(96) { 5 },
            encryptedAccountLabel = null,
            autoAcceptProof = null,
            coreHeightCreatedAt = 100_000,
            createdAt = 1_700_000_000_000,
            paymentChannelBroken = false,
            alias = null,
            note = null,
            isHidden = false,
            contactAccountLabel = null,
            acceptedAccounts = IntArray(0),
            hasExternalAccountReference = true,
            externalAccountReference = 4,
        )
        handler.onChangesetEnd(walletId, success = true)
        val after = handler.onLoadWalletList().single().identities.single().contacts.single()
        assertTrue(after.hasExternalAccountReference)
        assertEquals(4, after.externalAccountReference)
        assertEquals(4, db.dashpayDao().getContactRequestsByOwner(ownerId).single().externalAccountReference)
    }

    /**
     * dashpay/platform#4302 review: adding the backfill record and the
     * outbound-account marker must not change the JVM constructors of the two
     * restore holders, or a bridge compiled against the previous SDK throws
     * `NoSuchMethodError` when it builds restore rows. Pins both the
     * full-arity constructor (Java callers) and `WalletRestoreData`'s
     * default-argument synthetic (Kotlin callers leaving `providerSpecialTxs`
     * out) against the v4.2-dev parameter lists.
     */
    @Test
    fun restoreHoldersKeepTheirPreviousJvmConstructors() {
        fun ctorTypes(cls: Class<*>) = cls.declaredConstructors.map { it.parameterTypes.map { p -> p.name } }.toSet()

        val walletBase = listOf(
            "[B", "int", "[Lorg.dashfoundation.dashsdk.ffi.AccountSpecData;", "long", "long", "long",
            "int", "int", "int", "long",
            "[Lorg.dashfoundation.dashsdk.ffi.IdentityRestoreData;",
            "[Lorg.dashfoundation.dashsdk.ffi.PlatformAddressBalanceRestoreData;",
            "[Lorg.dashfoundation.dashsdk.ffi.UtxoRestoreData;",
            "[Lorg.dashfoundation.dashsdk.ffi.CoreAddressPoolRestoreData;",
            "[Lorg.dashfoundation.dashsdk.ffi.TrackedAssetLockRestoreData;",
            "[Lorg.dashfoundation.dashsdk.ffi.UnresolvedAssetLockTxRecordData;",
            "[Lorg.dashfoundation.dashsdk.ffi.ProviderSpecialTxRestoreData;",
            "[B",
        )
        val walletCtors = ctorTypes(org.dashfoundation.dashsdk.ffi.WalletRestoreData::class.java)
        assertTrue("full-arity constructor unchanged", walletCtors.contains(walletBase))
        assertTrue(
            "default-argument constructor unchanged",
            walletCtors.contains(walletBase + listOf("int", "kotlin.jvm.internal.DefaultConstructorMarker")),
        )

        val contactBase = listOf(
            "[B", "[B", "boolean", "int", "int", "int", "[B", "[B", "[B", "int", "long", "boolean",
            "java.lang.String", "java.lang.String", "boolean", "java.lang.String", "[I",
        )
        assertTrue(
            "contact restore constructor unchanged",
            ctorTypes(org.dashfoundation.dashsdk.ffi.ContactRequestRestoreData::class.java).contains(contactBase),
        )

        val keyBase = listOf(
            "int", "byte", "byte", "byte", "boolean", "[B", "byte", "[B", "java.lang.String",
            "boolean", "long", "boolean", "long",
        )
        val keyCtors = ctorTypes(org.dashfoundation.dashsdk.ffi.IdentityKeyRestoreData::class.java)
        assertTrue("key restore constructor unchanged", keyCtors.contains(keyBase))
        assertTrue(
            "key restore default-argument constructor unchanged",
            keyCtors.contains(keyBase + listOf("int", "kotlin.jvm.internal.DefaultConstructorMarker")),
        )

        assertEquals(
            "identity restore constructor unchanged",
            setOf(
                listOf(
                    "[B", "long", "long", "int", "byte", "[Ljava.lang.String;",
                    "[Lorg.dashfoundation.dashsdk.ffi.IdentityKeyRestoreData;",
                    "[Lorg.dashfoundation.dashsdk.ffi.ContactRequestRestoreData;",
                    "[[B",
                    "[Lorg.dashfoundation.dashsdk.ffi.PaymentRestoreData;",
                    "[Lorg.dashfoundation.dashsdk.ffi.ContactProfileRestoreData;",
                ),
            ),
            ctorTypes(org.dashfoundation.dashsdk.ffi.IdentityRestoreData::class.java),
        )

        // The new fields are still plain fields native can read by name.
        for ((cls, names) in listOf(
            org.dashfoundation.dashsdk.ffi.IdentityRestoreData::class.java to listOf("dashpayProfile"),
            org.dashfoundation.dashsdk.ffi.WalletRestoreData::class.java to listOf(
                "hasDashPayBackfill", "dashPayBackfillFloor", "dashPayBackfillRewoundFrom", "dashPayBackfillCovered",
                "unconfirmedOutgoingTxRecords",
            ),
            org.dashfoundation.dashsdk.ffi.ContactRequestRestoreData::class.java to listOf(
                "hasExternalAccountReference", "externalAccountReference",
            ),
            org.dashfoundation.dashsdk.ffi.IdentityKeyRestoreData::class.java to listOf(
                "disabledAtIsSome", "disabledAt",
            ),
        )) {
            for (name in names) assertNotNull("$name is a JVM field", cls.getField(name))
        }
    }

    @Test
    fun loadWalletListScopesToTheHandlerNetwork() = runTest {
        // A network-scoped handler must never hand the Rust loader a
        // foreign-network row — the loader inserts unconditionally, and a
        // single cross-network row aborts the whole transactional load.
        val scoped = PlatformWalletPersistenceHandler(
            db,
            Dispatchers.Unconfined,
            network = org.dashfoundation.dashsdk.Network.TESTNET,
        )
        val xpub = ByteArray(78) { 30 }
        scoped.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        scoped.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val mainnetWallet = ByteArray(32) { 9 }
        val mainnet = org.dashfoundation.dashsdk.Network.MAINNET.ffiValue
        scoped.onPersistWalletMetadata(mainnetWallet, mainnet, groupId, 0)
        scoped.onPersistAccountRegistration(
            mainnetWallet, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )

        val list = scoped.onLoadWalletList()
        assertEquals(1, list.size)
        assertTrue(walletId.contentEquals(list[0].walletId))
    }

    // ── DashPay contact profiles: delta upsert / tombstone, restore ───

    /** Persist one present contact-profile delta for [contactId] owned by [ownerId]. */
    private suspend fun persistContactProfile(
        ownerId: ByteArray,
        contactId: ByteArray,
        corePaymentAddress: ByteArray? = null,
        platformPaymentAddress: ByteArray? = null,
        shieldedAddress: ByteArray? = null,
    ) {
        handler.onChangesetBegin(walletId)
        handler.onPersistContactProfileDelta(
            walletId = walletId,
            ownerId = ownerId,
            contactId = contactId,
            isPresent = true,
            displayName = "Bob",
            bio = null,
            avatarUrl = "https://x/bob.png",
            avatarHash = ByteArray(32) { 23 },
            avatarHashPresent = true,
            avatarFingerprint = ByteArray(8),
            avatarFingerprintPresent = false,
            publicMessage = "yo",
            checkedAtMs = 1_700_000_111_000,
            corePaymentAddress = corePaymentAddress,
            platformPaymentAddress = platformPaymentAddress,
            shieldedAddress = shieldedAddress,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun shouldPersistAndRestoreAContactsPublishedPaymentAddresses() = runTest {
        // A contact's addresses ride its cached profile row and come back on
        // the restore row, so the contact screen shows them after a relaunch
        // without waiting for the next profile sweep.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
        val ownerId = ByteArray(32) { 34 }
        val contactId = ByteArray(32) { 35 }
        val platform = byteArrayOf(0x01) + ByteArray(20) { 7 }
        val shielded = ByteArray(43) { 8 }
        seedIdentity(ownerId)
        persistContactProfile(ownerId, contactId, platformPaymentAddress = platform, shieldedAddress = shielded)

        val row = db.dashpayDao().getContactProfilesByOwner(ownerId).single()
        assertNull(row.corePaymentAddress)
        assertTrue(platform.contentEquals(row.platformPaymentAddress!!))
        assertTrue(shielded.contentEquals(row.shieldedAddress!!))

        val restored = handler.onLoadWalletList().single().identities.single().contactProfiles.single()
        assertNull(restored.corePaymentAddress)
        assertTrue(platform.contentEquals(restored.platformPaymentAddress!!))
        assertTrue(shielded.contentEquals(restored.shieldedAddress!!))
    }

    @Test
    fun shouldPersistAndRestoreAContactsPostQuantumPlatformAddressAtItsLength() = runTest {
        // From protocol version 16 a profile publishes a post-quantum
        // Platform address: type byte 2 or 3 and a 32-byte hash, 33 bytes.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
        val ownerId = ByteArray(32) { 36 }
        val contactId = ByteArray(32) { 37 }
        val platform = byteArrayOf(0x02) + ByteArray(32) { 9 }
        seedIdentity(ownerId)
        persistContactProfile(ownerId, contactId, platformPaymentAddress = platform)

        val row = db.dashpayDao().getContactProfilesByOwner(ownerId).single()
        assertTrue(platform.contentEquals(row.platformPaymentAddress!!))

        val restored = handler.onLoadWalletList().single().identities.single().contactProfiles.single()
        assertTrue(platform.contentEquals(restored.platformPaymentAddress!!))
    }

    @Test
    fun contactProfileDeltaUpsertsPresentRow() = runTest {
        // A present `IdentityEntryFFI.contact_profiles` row must land as a
        // cached contact-profile row — with the avatar byte fields gated on
        // their `_present` flags (all-zero is a valid hash value, so
        // nullability must come from the flag, not the bytes).
        val ownerId = ByteArray(32) { 22 }
        val contactId = ByteArray(32) { 33 }
        seedIdentity(ownerId)
        persistContactProfile(ownerId, contactId)

        val rows = db.dashpayDao().getContactProfilesByOwner(ownerId)
        assertEquals(1, rows.size)
        val row = rows[0]
        assertEquals(testnet, row.networkRaw)
        assertTrue(contactId.contentEquals(row.contactIdentityId))
        assertEquals("Bob", row.displayName)
        assertNull(row.bio)
        assertEquals("https://x/bob.png", row.avatarUrl)
        assertTrue(ByteArray(32) { 23 }.contentEquals(row.avatarHash!!))
        assertNull(row.avatarFingerprint)
        assertEquals("yo", row.publicMessage)
        assertEquals(1_700_000_111_000, row.checkedAtMs)
    }

    @Test
    fun contactProfileTombstoneDeletesTheRow() = runTest {
        // An `is_present == false` delta means the contact removed their
        // on-chain profile: the persisted row must be DELETED. An
        // upsert-only pipeline would show the stale name/avatar forever.
        val ownerId = ByteArray(32) { 24 }
        val contactId = ByteArray(32) { 25 }
        seedIdentity(ownerId)
        persistContactProfile(ownerId, contactId)
        assertEquals(1, db.dashpayDao().getContactProfilesByOwner(ownerId).size)

        handler.onChangesetBegin(walletId)
        val code = handler.onPersistContactProfileDelta(
            walletId = walletId,
            ownerId = ownerId,
            contactId = contactId,
            isPresent = false,
            displayName = null,
            bio = null,
            avatarUrl = null,
            avatarHash = ByteArray(32),
            avatarHashPresent = false,
            avatarFingerprint = ByteArray(8),
            avatarFingerprintPresent = false,
            publicMessage = null,
            checkedAtMs = 1_700_000_222_000,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertEquals(0, code)

        assertTrue(db.dashpayDao().getContactProfilesByOwner(ownerId).isEmpty())
    }

    @Test
    fun contactProfileDeltaIsDiscardedOnChangesetRollback() = runTest {
        // The delta must ride the stage() buffer like every other
        // changeset write: a rolled-back round leaves no row (an eager
        // write here would survive a failed Rust-side round and desync
        // the mirror from the authoritative state).
        val ownerId = ByteArray(32) { 28 }
        val contactId = ByteArray(32) { 29 }
        seedIdentity(ownerId)

        handler.onChangesetBegin(walletId)
        handler.onPersistContactProfileDelta(
            walletId = walletId,
            ownerId = ownerId,
            contactId = contactId,
            isPresent = true,
            displayName = "Ghost",
            bio = null,
            avatarUrl = null,
            avatarHash = ByteArray(32),
            avatarHashPresent = false,
            avatarFingerprint = ByteArray(8),
            avatarFingerprintPresent = false,
            publicMessage = null,
            checkedAtMs = 1,
        )
        // Still buffered.
        assertTrue(db.dashpayDao().getContactProfilesByOwner(ownerId).isEmpty())
        handler.onChangesetEnd(walletId, success = false)

        assertTrue(db.dashpayDao().getContactProfilesByOwner(ownerId).isEmpty())
    }

    @Test
    fun loadWalletListRoundTripsPaymentsAndContactProfiles() = runTest {
        // Relaunch-durability for the two #3841 stores: payments (Sent
        // entries + memos are NOT re-derivable from UTXOs — losing them
        // here loses them forever) and the contact-profile cache (the
        // contacts UI shows names from it before the first profile sweep).
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )
        val ownerId = ByteArray(32) { 26 }
        val contactId = ByteArray(32) { 27 }
        seedIdentity(ownerId)
        persistContactProfile(ownerId, contactId)
        // The load path reads whatever payment rows are stored.
        db.dashpayDao().upsertPayments(
            listOf(
                org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity(
                    networkRaw = testnet,
                    ownerIdentityId = ownerId,
                    counterpartyIdentityId = contactId,
                    amountDuffs = 123_456,
                    directionRaw = 0, // Sent
                    statusRaw = 1, // Confirmed
                    txid = "aa".repeat(32),
                    memo = "for pizza",
                ),
            ),
        )

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        val identity = list[0].identities.single()

        assertEquals(1, identity.payments.size)
        val payment = identity.payments[0]
        assertEquals("aa".repeat(32), payment.txid)
        assertTrue(contactId.contentEquals(payment.counterpartyId))
        assertEquals(123_456L, payment.amountDuffs)
        assertEquals(0.toByte(), payment.directionRaw)
        assertEquals(1.toByte(), payment.statusRaw)
        assertEquals("for pizza", payment.memo)

        assertEquals(1, identity.contactProfiles.size)
        val profile = identity.contactProfiles[0]
        assertTrue(contactId.contentEquals(profile.contactId))
        assertEquals("Bob", profile.displayName)
        assertNull(profile.bio)
        assertEquals("https://x/bob.png", profile.avatarUrl)
        assertTrue(ByteArray(32) { 23 }.contentEquals(profile.avatarHash!!))
        assertNull(profile.avatarFingerprint)
        assertEquals("yo", profile.publicMessage)
        assertEquals(1_700_000_111_000, profile.checkedAtMs)
    }

    // ── Free-function encoders ────────────────────────────────────────

    @Test
    fun outPointHexEncodesDisplayOrderTxidAndVout() {
        val txid = ByteArray(32) { it.toByte() } // 00 01 02 … 1f (wire order)
        val outpoint = makeOutpoint(txid, 5)
        val hex = encodeOutPointHex(outpoint)
        // Display order reverses the txid; vout appended decimal.
        assertTrue(hex.endsWith(":5"))
        assertTrue(hex.startsWith("1f1e1d")) // reversed leading bytes
    }

    @Test
    fun outPointHexDecodeIsExactInverseOfEncode() {
        // Round-trip a known outpoint (wire-order txid + vout) through
        // encode → decode and back; the decoded 36 bytes must equal the
        // original, proving `decodeOutPointHex` is the exact inverse used
        // to rebuild the Rust-side outpoint from the persisted display-hex
        // key. Parity with the Swift `decodeOutPointHex` round-trip.
        val txid = ByteArray(32) { it.toByte() } // 00 01 … 1f wire order
        val outpoint = makeOutpoint(txid, 7)
        val hex = encodeOutPointHex(outpoint)
        val decoded = decodeOutPointHex(hex)
        assertNotNull(decoded)
        assertTrue(outpoint.contentEquals(decoded!!))
        // The wire txid is recoverable as the first 32 bytes (the join key
        // for the unresolved-record path).
        assertTrue(txid.contentEquals(decoded.copyOfRange(0, 32)))
        // Malformed inputs fail closed.
        assertNull(decodeOutPointHex("not-an-outpoint"))
        assertNull(decodeOutPointHex("${"ab".repeat(31)}:0")) // 62-char txid
    }

    @Test
    fun loadWalletListRestoresAssetLockResumeState() = runTest {
        // prior-1 regression: the JNI wallet-restore path must carry the
        // persisted asset-lock resume state across a cold restart —
        // tracked asset locks (ALL statuses; Rust drops Consumed itself),
        // the unresolved funding-tx records for the still-Broadcast rows
        // joined to their transaction, and the last-applied chainlock.
        // Mirror of the Swift `buildAssetLockRestoreBuffer` /
        // `buildUnresolvedAssetLockTxRecordBuffer` / `lastAppliedChainLockBytes`
        // round-trips.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )

        // Stamp the last-applied chainlock onto the wallet (bincode blob is
        // opaque to Kotlin — round-tripped verbatim).
        val chainLockBytes = ByteArray(48) { (it + 1).toByte() }
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId, false, 0, false, 0, 0, 0, 0, chainLockBytes,
        )
        handler.onChangesetEnd(walletId, success = true)

        // A still-Broadcast (statusRaw 1) asset lock WITH a matching
        // funding transaction — the resumable + unresolved case.
        val fundingTxid = ByteArray(32) { 51 }
        val fundingOutpoint = makeOutpoint(fundingTxid, 0)
        val fundingTxData = ByteArray(24) { 52 }
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, fundingTxData, 2, 200, ByteArray(32) { 60 },
            1_700_000_000, 0, "Standard", 0, 90_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0, // funding tx: no inputs of ours
            accountTypeTag = 0, accountIndex = 0,
        )
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = fundingOutpoint,
            transactionBytes = fundingTxData,
            accountIndex = 0,
            fundingType = 0, // IdentityRegistration
            identityIndex = 0,
            amountDuffs = 90_000,
            status = 1, // Broadcast (< 2 → resumable + unresolved)
            proofBytes = null,
        )
        // A terminal Consumed (statusRaw 4) asset lock — the Kotlin builder
        // emits it (Rust `build_unused_asset_locks` is the sole Consumed
        // filter); it is NOT eligible for the unresolved-record set.
        val consumedTxid = ByteArray(32) { 71 }
        val consumedOutpoint = makeOutpoint(consumedTxid, 1)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = consumedOutpoint,
            transactionBytes = ByteArray(16) { 72 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 1,
            amountDuffs = 55_000,
            status = 4, // Consumed
            proofBytes = ByteArray(8) { 73 },
        )
        handler.onChangesetEnd(walletId, success = true)

        val list = handler.onLoadWalletList()
        assertEquals(1, list.size)
        val entry = list[0]

        // ── Last-applied chainlock round-trips verbatim ──────────────
        assertTrue(chainLockBytes.contentEquals(entry.lastAppliedChainLockBytes))

        // ── Tracked asset locks: BOTH rows, including the Consumed one ─
        // (Kotlin does not filter; Rust drops Consumed at load).
        val tracked = entry.trackedAssetLocks.sortedBy { it.status }
        assertEquals(2, tracked.size)

        val broadcast = tracked[0]
        assertEquals(1.toByte(), broadcast.status)
        assertTrue(fundingOutpoint.contentEquals(broadcast.outPoint))
        assertTrue(fundingTxData.contentEquals(broadcast.transactionBytes))
        assertEquals(0, broadcast.accountIndex)
        assertEquals(0.toByte(), broadcast.fundingType)
        assertEquals(0, broadcast.identityIndex)
        assertEquals(90_000L, broadcast.amountDuffs)
        // No proof yet on a Broadcast lock → empty (Rust maps to null/0).
        assertEquals(0, broadcast.proofBytes.size)

        val consumed = tracked[1]
        assertEquals(4.toByte(), consumed.status)
        assertTrue(consumedOutpoint.contentEquals(consumed.outPoint))
        assertEquals(1, consumed.identityIndex)
        assertEquals(55_000L, consumed.amountDuffs)
        assertEquals(8, consumed.proofBytes.size)

        // ── Unresolved funding-tx records: only the statusRaw < 2 row ──
        // joined to its persisted transaction (the Consumed row is excluded
        // by the getUnresolvedByWallet filter).
        assertEquals(1, entry.unresolvedAssetLockTxRecords.size)
        val rec = entry.unresolvedAssetLockTxRecords[0]
        assertEquals(0, rec.accountIndex)
        assertTrue(fundingTxData.contentEquals(rec.txBytes))
        assertEquals(2, rec.contextRaw) // InBlock
        assertEquals(200, rec.blockHeight)
        assertEquals(32, rec.blockHash.size)
        assertTrue(ByteArray(32) { 60 }.contentEquals(rec.blockHash))
        assertEquals(1_700_000_000L, rec.blockTimestamp)
        assertEquals(1_699_999_000L, rec.firstSeen)
    }

    @Test
    fun assetLockPersistRoundTrips() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 40 }, 1)
        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = outpoint,
            transactionBytes = ByteArray(20) { 41 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = 100_000,
            status = 1, // Broadcast
            proofBytes = null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint))
        assertNotNull(row)
        assertEquals(100_000L, row!!.amountDuffs)
        assertEquals(1, row.statusRaw)
        assertFalse(row.proofBytes != null)
    }

    @Test
    fun assetLockUpsertNeverRegressesAConsumedRow() = runTest {
        // The upsert-side twin of the delete guard below, matching Swift's
        // skip and SQLite's WHERE clause: Consumed is the terminal state,
        // and a stale reconstruction/enrichment snapshot folded after the
        // live consumption write must not regress it.
        val outpoint = makeOutpoint(ByteArray(32) { 48 }, 0)
        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = outpoint,
            transactionBytes = ByteArray(20) { 49 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = 70_000,
            status = 4, // Consumed — terminal
            proofBytes = ByteArray(8) { 50 },
        )
        // The stale snapshot arrives after the consumption write.
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = outpoint,
            transactionBytes = ByteArray(20) { 49 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = 70_000,
            status = 1, // Broadcast — a stale pre-consumption view
            proofBytes = null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint))
        assertNotNull(row)
        assertEquals(
            "a stale non-Consumed snapshot must not regress the terminal",
            4,
            row!!.statusRaw,
        )
    }

    @Test
    fun assetLockRemovalNeverDeletesAConsumedRow() = runTest {
        // Parity with SQLite (`status != 'consumed'`) and Swift
        // (`statusRaw == 4` skip): a Consumed row is deliberately retained
        // for historical lookup, and neither removal producer — a
        // rejected-at-broadcast Built row, or the sweep cascade for a swept
        // funding tx — can legitimately name one, so a removal reaching a
        // consumed row is by construction a stale write. Kotlin deleted
        // unconditionally.
        val liveOutpoint = makeOutpoint(ByteArray(32) { 43 }, 0)
        val consumedOutpoint = makeOutpoint(ByteArray(32) { 44 }, 1)
        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = liveOutpoint,
            transactionBytes = ByteArray(20) { 45 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = 100_000,
            status = 1, // Broadcast — a removal may take this one
            proofBytes = null,
        )
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = consumedOutpoint,
            transactionBytes = ByteArray(20) { 46 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 1,
            amountDuffs = 55_000,
            status = 4, // Consumed — terminal, retained for history
            proofBytes = ByteArray(8) { 47 },
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockRemoval(walletId, liveOutpoint)
        handler.onPersistAssetLockRemoval(walletId, consumedOutpoint)
        handler.onChangesetEnd(walletId, success = true)

        assertNull(
            "a live row is removable",
            db.assetLockDao().getByOutPointHex(encodeOutPointHex(liveOutpoint)),
        )
        val consumed = db.assetLockDao().getByOutPointHex(encodeOutPointHex(consumedOutpoint))
        assertNotNull("a stale removal must never take the Consumed terminal", consumed)
        assertEquals(4, consumed!!.statusRaw)
    }

    // ── Invitations (DIP-13) ──────────────────────────────────────────

    @Test
    fun invitationPersistRoundTripsEveryField() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 50 }, 2)
        handler.onChangesetBegin(walletId)
        assertEquals(
            0,
            handler.onPersistInvitationUpsert(
                walletId = walletId,
                outPoint = outpoint,
                fundingIndex = 3,
                amountDuffs = 3_000_000,
                expiryUnix = 1_800_086_400,
                createdAtSecs = 1_800_000_000,
                hasInviter = true,
                status = 0, // Created
            ),
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.invitationDao().getByOutPointHex(encodeOutPointHex(outpoint))
        assertNotNull(row)
        assertTrue(outpoint.contentEquals(row!!.rawOutPoint))
        assertTrue(walletId.contentEquals(row.walletId))
        assertEquals(3, row.fundingIndexRaw)
        assertEquals(3_000_000L, row.amountDuffs)
        assertEquals(1_800_086_400, row.expiryUnix)
        assertEquals(1_800_000_000, row.createdAtSecs)
        assertTrue(row.hasInviter)
        assertEquals(0, row.statusRaw)
        assertFalse(row.reclaimInFlight)
    }

    @Test
    fun invitationUpsertPreservesClientWrittenStatusAndMarker() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 51 }, 0)
        val hex = encodeOutPointHex(outpoint)
        handler.onPersistInvitationUpsert(
            walletId, outpoint,
            fundingIndex = 0, amountDuffs = 300_000, expiryUnix = 10,
            createdAtSecs = 5, hasInviter = false, status = 0,
        )
        // The app writes the terminal status + marker locally (Rust never
        // emits transitions); a Rust re-emit of the same outpoint with the
        // original Created status must not reset them.
        db.invitationDao().setStatusAndMarker(hex, 2, true, 99L)

        handler.onPersistInvitationUpsert(
            walletId, outpoint,
            fundingIndex = 0, amountDuffs = 300_000, expiryUnix = 10,
            createdAtSecs = 5, hasInviter = false, status = 0,
        )

        val row = db.invitationDao().getByOutPointHex(hex)
        assertEquals(2, row!!.statusRaw)
        assertTrue(row.reclaimInFlight)
    }

    @Test
    fun invitationRemovalDeletesTheRowByTheSameKey() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 52 }, 7)
        handler.onPersistInvitationUpsert(
            walletId, outpoint,
            fundingIndex = 1, amountDuffs = 300_000, expiryUnix = 1,
            createdAtSecs = 1, hasInviter = false, status = 0,
        )
        assertNotNull(db.invitationDao().getByOutPointHex(encodeOutPointHex(outpoint)))

        assertEquals(0, handler.onPersistInvitationRemoval(walletId, outpoint))
        assertNull(db.invitationDao().getByOutPointHex(encodeOutPointHex(outpoint)))
    }

    @Test
    fun invitationWriteInRolledBackRoundNeverLands() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 53 }, 0)
        handler.onChangesetBegin(walletId)
        handler.onPersistInvitationUpsert(
            walletId, outpoint,
            fundingIndex = 0, amountDuffs = 300_000, expiryUnix = 1,
            createdAtSecs = 1, hasInviter = false, status = 0,
        )
        handler.onChangesetEnd(walletId, success = false)

        assertNull(db.invitationDao().getByOutPointHex(encodeOutPointHex(outpoint)))
    }

    // ── Invitation funding-index pool durability ──────────────────────

    private fun poolEntry(accountTypeTag: Byte): Int =
        handler.onPersistAccountAddressPoolEntry(
            walletId = walletId,
            accountTypeTag = accountTypeTag,
            accountStandardTag = 0,
            accountIndex = 0,
            accountRegistrationIndex = 0,
            accountKeyClass = 0,
            accountUserIdentityId = ByteArray(0),
            accountFriendIdentityId = ByteArray(0),
            poolTypeTag = 3, // AbsentHardened
            publicKey = ByteArray(33) { 9 },
            hasPublicKey = true,
            addressPoolTypeTag = 3,
            addressIndex = 0,
            isUsed = true,
            addressBase58 = "yTestInvitationPoolAddress000000",
            derivationPath = "m/9'/1'/5'/3'/0'",
        )

    @Test
    fun invitationPoolEntryCreatesTheMissingAccountRow() = runTest {
        // Wallet exists, but the IdentityInvitation account row was never
        // registered (e.g. an install predating invitation support). The
        // pool write is the funding-index durability record, so it must
        // create the account row instead of silently skipping.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        handler.onChangesetBegin(walletId)
        assertEquals(0, poolEntry(accountTypeTag = 5))
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))

        val accounts = db.accountDao().observeByWallet(walletId).first()
        assertEquals(1, accounts.size)
        assertEquals(5, accounts[0].accountType)
        val addresses = db.coreAddressDao().observeByAccount(accounts[0].id).first()
        assertEquals(1, addresses.size)
    }

    @Test
    fun invitationPoolEntryWithoutWalletFailsTheRound() = runTest {
        // No wallet row at all: the account row cannot be created (FK), so
        // the round must FAIL — a silently-skipped write here would let
        // Rust broadcast a voucher whose funding index never became
        // durable (the voucher-key-reuse defect class).
        handler.onChangesetBegin(walletId)
        assertEquals(0, poolEntry(accountTypeTag = 5)) // staged, not yet run
        assertEquals(1, handler.onChangesetEnd(walletId, success = true))
    }

    @Test
    fun nonInvitationPoolEntryWithMissingAccountStillSkipsSilently() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        handler.onChangesetBegin(walletId)
        assertEquals(0, poolEntry(accountTypeTag = 0)) // Standard
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))

        // Unchanged pre-invitation behavior: no account row conjured.
        assertTrue(db.accountDao().observeByWallet(walletId).first().isEmpty())
    }

    // ── Asset-lock spend visibility ────────────────────────────────────

    /**
     * An asset-lock tx burns its value into the special-tx payload and often
     * has no wallet-owned standard output, so SPV block matching can miss it:
     * the spender's transaction row never advances past mempool context and
     * the in-block flip in onWalletChangesetTransaction never runs — the
     * funding TXO sits at isSpent=false (spendingTxid set) FOREVER, and every
     * isSpent-based balance read overstates the wallet. The lock's own status
     * DOES keep arriving; from InstantSendLocked on, the upsert must flip
     * linked TXOs.
     */
    @Test
    fun assetLockStatusAdvanceFlipsItsFundingTxos() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val lockTxid = ByteArray(32) { 7 }
        db.transactionDao().upsert(
            TransactionEntity(txid = lockTxid, transactionData = ByteArray(4), context = 0),
        )
        val outpoint = ByteArray(36) { 9 }
        db.txoDao().upsert(
            TxoEntity(
                outpoint = outpoint,
                vout = 0,
                amount = 1_000_000,
                address = "yTest",
                walletId = walletId,
                spendingTxid = lockTxid,
                spendingInputIndex = 0,
                isSpent = false,
            ),
        )

        // Broadcast (1) must NOT flip — the network holds no lock yet and a
        // pre-broadcast abort could still release the inputs.
        handler.onPersistAssetLockUpsert(
            walletId, lockTxid + ByteArray(4), ByteArray(4), 0, 1, 0, 999_545, 1, null,
        )
        assertFalse(db.txoDao().getByOutpoint(outpoint)!!.isSpent)

        // InstantSendLocked (2): the network has locked the inputs — flip.
        handler.onPersistAssetLockUpsert(
            walletId, lockTxid + ByteArray(4), ByteArray(4), 0, 1, 0, 999_545, 2, null,
        )
        assertTrue(db.txoDao().getByOutpoint(outpoint)!!.isSpent)
    }

    /** The Consumed (4) terminal upsert heals rows a missed IS/CL never flipped. */
    @Test
    fun assetLockConsumedHealsAStaleUnspentRow() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val lockTxid = ByteArray(32) { 8 }
        db.transactionDao().upsert(
            TransactionEntity(txid = lockTxid, transactionData = ByteArray(4), context = 0),
        )
        val outpoint = ByteArray(36) { 10 }
        db.txoDao().upsert(
            TxoEntity(
                outpoint = outpoint,
                vout = 0,
                amount = 9_999_545,
                address = "yTest2",
                walletId = walletId,
                spendingTxid = lockTxid,
                spendingInputIndex = 0,
                isSpent = false,
            ),
        )

        handler.onPersistAssetLockUpsert(
            walletId, lockTxid + ByteArray(4), ByteArray(4), 0, 1, 0, 9_999_545, 4, null,
        )
        assertTrue(db.txoDao().getByOutpoint(outpoint)!!.isSpent)
    }

    /**
     * Registers [wallet] with one BIP44 account, one owned [address], and
     * one plain unspent output on `<txid>:0` — the ordinary restorable
     * shape, with no spender linked.
     */
    private suspend fun seedRestorableWallet(
        wallet: ByteArray,
        address: String,
        txid: ByteArray,
        xpubFill: Byte,
    ) {
        seedWalletWithAddress(wallet, address, xpubFill)

        handler.onChangesetBegin(wallet)
        handler.onWalletChangesetUtxoAdded(
            wallet, txid, 0, 999_545, address, ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(wallet, success = true)
    }

    /**
     * Seeds the state an OLDER build left behind on [wallet]: a funding
     * TXO whose spender is the asset-lock transaction [lockTxid], stuck
     * at MEMPOOL context because SPV block matching never matched the
     * lock, so `onWalletChangesetTransaction`'s in-block flip never ran
     * and the row stays `isSpent = false` with `spendingTxid` linked.
     */
    private suspend fun seedFundingTxoSpentByAMempoolAssetLock(
        wallet: ByteArray,
        address: String,
        fundingTxid: ByteArray,
        lockTxid: ByteArray,
        xpubFill: Byte,
    ) {
        seedRestorableWallet(wallet, address, fundingTxid, xpubFill)

        handler.onChangesetBegin(wallet)
        recordTransaction(
            handler,
            wallet, lockTxid, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "AssetLock", 0, -999_545, 0, false, "", 1_700_000_100,
            makeOutpoint(fundingTxid, 0), 1,
        )
        handler.onChangesetEnd(wallet, success = true)

        val txo = db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!
        assertFalse("precondition: the missed flip leaves the row unspent", txo.isSpent)
        assertTrue(lockTxid.contentEquals(txo.spendingTxid!!))
    }

    /**
     * A directly-written asset-lock row, the way a build predating the
     * callback-time reconcile would have left it: terminal `Consumed`,
     * no further upsert coming.
     */
    private suspend fun seedConsumedAssetLockRow(
        wallet: ByteArray,
        lockTxid: ByteArray,
        vout: Int,
    ) {
        db.assetLockDao().upsert(
            AssetLockEntity(
                outPointHex = encodeOutPointHex(makeOutpoint(lockTxid, vout)),
                walletId = wallet,
                transactionBytes = ByteArray(10) { 5 },
                fundingTypeRaw = 0,
                identityIndexRaw = 0,
                amountDuffs = 999_545,
                statusRaw = 4,
            ),
        )
    }

    private fun restoredUtxoCount(wallet: ByteArray): Int = restoredUtxoTxids(wallet).size

    /** Hex prev-txids the restore hands back for [wallet], sorted. */
    private fun restoredUtxoTxids(wallet: ByteArray): List<String> {
        val entry = handler.onLoadWalletList().firstOrNull { it.walletId.contentEquals(wallet) }
        // Name a missing wallet rather than letting it surface as a
        // NoSuchElementException from the mapping below.
        assertNotNull("the restore must still carry this wallet", entry)
        return entry!!.utxos.map { it.prevTxid.toHex() }.sorted()
    }

    /**
     * The restore-time half of the same defect, on the state an OLDER
     * build left behind: the funding TXO is linked to a spending tx
     * stuck at MEMPOOL context (SPV block matching never matched the
     * lock, so the in-block flip never ran) while the lock row itself
     * already reads `Consumed`.
     *
     * `Consumed` is terminal — the lock never upserts again — so the
     * callback-time reconcile has no future event to repair this with.
     * Every relaunch would hand the consumed output back to Rust as
     * spendable and re-inflate the balance. The restore guard must both
     * exclude it and heal the row in place.
     */
    @Test
    fun loadSkipsAndHealsATxoConsumedByAFinalizedAssetLock() = runTest {
        val fundingTxid = ByteArray(32) { 51 }
        val lockTxid = ByteArray(32) { 52 }
        seedFundingTxoSpentByAMempoolAssetLock(
            walletId, "yLockFunder", fundingTxid, lockTxid, 30,
        )

        // Without a finalized lock row this IS the phantom UTXO: the
        // restore hands the consumed output straight back to Rust.
        assertEquals(1, restoredUtxoCount(walletId))

        seedConsumedAssetLockRow(walletId, lockTxid, vout = 0)

        assertEquals(
            "the finalized lock's funding output must not rehydrate as spendable",
            0,
            restoredUtxoCount(walletId),
        )
        assertTrue(
            "and the stale flag must be healed in place",
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent,
        )
    }

    /**
     * Same defect, on the outpoint shape DIP-0027 actually permits: one
     * funding transaction may carry several credit outputs, and Rust
     * persists each tracked lock under its own credit-output index
     * (`wallet/asset_lock/sync/reconstruction.rs`), so a perfectly valid
     * lock row can be keyed `<txid>:1` with no `<txid>:0` row anywhere.
     *
     * A guard that probes the synthetic vout-0 outpoint misses it and
     * hands the consumed output straight back as spendable — the finality
     * signal belongs to the transaction, not to one of its outputs.
     */
    @Test
    fun loadSkipsATxoConsumedByAFinalizedAssetLockPersistedAtANonZeroVout() = runTest {
        val fundingTxid = ByteArray(32) { 61 }
        val lockTxid = ByteArray(32) { 62 }
        seedFundingTxoSpentByAMempoolAssetLock(
            walletId, "yLockFunderVout1", fundingTxid, lockTxid, 31,
        )
        assertEquals(1, restoredUtxoCount(walletId))

        // ONLY the second credit output is persisted — no `:0` row exists.
        seedConsumedAssetLockRow(walletId, lockTxid, vout = 1)
        assertNull(
            "the fixture must not leave a vout-0 row for the guard to find",
            db.assetLockDao().getByOutPointHex(encodeOutPointHex(makeOutpoint(lockTxid, 0))),
        )

        assertEquals(
            "finality belongs to the funding transaction, not to credit output 0",
            0,
            restoredUtxoCount(walletId),
        )
        assertTrue(
            "and the stale flag must be healed in place",
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent,
        )
    }

    /**
     * Rebuild the fixture on a database whose statements starting with
     * [failingSqlPrefix] can be faulted mid-test. The helper factory is
     * fixed when the database is built, so this replaces the shared
     * fixture rather than decorating it. The injector comes back
     * disarmed — arm it once the seed data is in.
     */
    private fun useFaultedDatabase(failingSqlPrefix: String): SingleStatementFaultInjector {
        val faults = SingleStatementFaultInjector(failingSqlPrefix)
        db.close()
        db = Room.inMemoryDatabaseBuilder(
            ApplicationProvider.getApplicationContext<Context>(),
            DashDatabase::class.java,
        )
            .allowMainThreadQueries()
            .openHelperFactory(faults)
            .build()
        handler = newHandler()
        return faults
    }

    // ── Load failure policy ───────────────────────────────────────────
    //
    // The load slots are array-shaped, so a load reports failure the only
    // way it can: by throwing. The JNI trampoline turns the pending
    // exception into a non-zero FFI load code, reaching the host as
    // `PersisterLoadFatal` (50). Degrading to an empty array would instead
    // report a SUCCESSFUL restore of nothing, which Rust reads as a fresh
    // device — a store fault masquerading as data loss. Swift parity:
    // `loadWalletList` returns `errored = true`.

    @Test
    fun aFailingWalletFetchFailsTheLoadRatherThanRestoringNothing() = runTest {
        val faults = useFaultedDatabase("SELECT * FROM wallets")
        seedRestorableWallet(walletId, "yLoadFailFunder", ByteArray(32) { 81 }, 34)

        // Control: the wallet restores while the fetch is readable, so the
        // failure below is the injected fault and not the fixture.
        assertEquals(1, handler.onLoadWalletList().size)

        faults.armed = true
        assertThrows(
            "a failed wallet fetch must fail the load; an empty restore would " +
                "report every persisted wallet as absent",
            SQLiteException::class.java,
        ) { handler.onLoadWalletList() }
    }

    @Test
    fun shouldFailTheLoadWhenTheUnresolvedAssetLocksCannotBeRead() = runTest {
        // Without them a lock's funding transaction would pass for a send.
        val faults = useFaultedDatabase(
            "SELECT * FROM asset_locks WHERE walletId = ? AND statusRaw < 2",
        )
        seedRestorableWallet(walletId, "yLockFailFunder", ByteArray(32) { 82 }, 35)
        assertEquals(1, handler.onLoadWalletList().size)

        faults.armed = true
        assertThrows(SQLiteException::class.java) { handler.onLoadWalletList() }
    }

    @Test
    fun aFailingShieldedNoteFetchFailsTheLoad() = runTest {
        val faults = useFaultedDatabase("SELECT * FROM shielded_notes")
        handler.onChangesetBegin(walletId)
        handler.onPersistShieldedNote(
            walletId = walletId,
            noteWalletId = walletId,
            accountIndex = 0,
            position = 3,
            cmx = ByteArray(32) { 82 },
            nullifier = ByteArray(32) { 83 },
            blockHeight = 50,
            isSpent = 0,
            value = 100_000,
            noteData = ByteArray(115) { 84 },
        )
        handler.onChangesetEnd(walletId, success = true)

        // Control, as above.
        assertEquals(1, handler.onLoadShieldedNotes().size)

        faults.armed = true
        assertThrows(
            "a failed shielded-note fetch must fail the load; an empty restore " +
                "would report the persisted notes as absent",
            SQLiteException::class.java,
        ) { handler.onLoadShieldedNotes() }
    }

    /**
     * Failure policy for the finality lookup the guard depends on.
     *
     * An unreadable asset-lock table cannot answer whether the output is
     * gone. Withholding the one candidate it could not judge would
     * under-report the wallet's funds — the same apparent data loss an
     * empty restore produces, just quieter — so the read failure fails
     * the whole load and the host retries. Swift parity:
     * `finalizedAssetLockFundingTxids` bails with `errored = true`.
     *
     * The fault is injected at the single prepared statement, not at the
     * table, because the table is read by two other restore builders
     * whose own failure modes are out of this guard's hands.
     */
    @Test
    fun aFailingFinalizedLockLookupFailsTheLoad() = runTest {
        val faults = useFaultedDatabase("SELECT MAX(statusRaw) FROM asset_locks")

        val fundingTxid = ByteArray(32) { 71 }
        val lockTxid = ByteArray(32) { 72 }
        seedFundingTxoSpentByAMempoolAssetLock(
            walletId, "yLockFunderThrow", fundingTxid, lockTxid, 32,
        )
        seedConsumedAssetLockRow(walletId, lockTxid, vout = 0)
        // Sentinel: an ordinary unspent output on the same wallet, with
        // no spender at all, so it never reaches the lookup.
        val sentinelTxid = ByteArray(32) { 73 }
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, sentinelTxid, 0, 500_000, "yLockFunderThrow",
            ByteArray(25) { 6 }, 100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        // Control: with the lookup readable the load succeeds, excludes
        // the consumed output and keeps the sentinel — so the failure
        // below is the injected fault, not the fixture.
        assertEquals(listOf(sentinelTxid.toHex()), restoredUtxoTxids(walletId))
        assertTrue(db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent)

        // Re-stale the healed row so the unreadable pass faces the same
        // decision the readable one just made.
        db.txoDao().upsert(
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.copy(isSpent = false),
        )
        faults.armed = true

        assertThrows(
            "an unanswerable finality lookup must fail the load, not silently " +
                "withhold the output it could not judge",
            SQLiteException::class.java,
        ) { handler.onLoadWalletList() }
        assertFalse(
            "an unanswerable lookup proves nothing, so it must not heal the flag",
            db.txoDao().getByOutpoint(makeOutpoint(fundingTxid, 0))!!.isSpent,
        )
    }

    // ── Asset locks: Consumed is terminal ─────────────────────────────
    //
    // Swift parity with `persistAssetLocks`
    // (PlatformWalletPersistenceHandler.swift:270 upsert, :310 removal).
    // Consumed (4) is the terminal lifecycle state and the writers race:
    // the wallet-event adapter's batched drain can deliver a stale
    // reconstruction snapshot AFTER the live flow's consumption write.

    /** Upsert [outpoint] at [status] in its own committed round. */
    private fun persistAssetLock(
        outpoint: ByteArray,
        status: Byte,
        amountDuffs: Long = 100_000,
        proofBytes: ByteArray? = null,
    ) {
        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockUpsert(
            walletId = walletId,
            outPoint = outpoint,
            transactionBytes = ByteArray(20) { 41 },
            accountIndex = 0,
            fundingType = 0,
            identityIndex = 0,
            amountDuffs = amountDuffs,
            status = status,
            proofBytes = proofBytes,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun shouldNotRegressAConsumedAssetLockOnAStaleNonConsumedUpsert() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 60 }, 0)
        persistAssetLock(outpoint, status = 4, proofBytes = ByteArray(8) { 1 })

        // Stale replay of an older Broadcast snapshot.
        persistAssetLock(outpoint, status = 1, amountDuffs = 999, proofBytes = null)

        val row = db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint))!!
        assertEquals(4, row.statusRaw)
        // The whole row is skipped, not merely the status column.
        assertEquals(100_000L, row.amountDuffs)
        assertNotNull(row.proofBytes)
    }

    @Test
    fun shouldStillAcceptAnotherConsumedWriteOnAConsumedAssetLock() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 61 }, 0)
        persistAssetLock(outpoint, status = 4)
        persistAssetLock(outpoint, status = 4, amountDuffs = 250_000, proofBytes = ByteArray(4) { 7 })

        val row = db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint))!!
        assertEquals(4, row.statusRaw)
        assertEquals(250_000L, row.amountDuffs)
        assertNotNull(row.proofBytes)
    }

    @Test
    fun shouldKeepNonConsumedAssetLockStatusesLastWriteWinsInBothDirections() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 62 }, 0)
        val hex = encodeOutPointHex(outpoint)

        persistAssetLock(outpoint, status = 1) // Broadcast
        persistAssetLock(outpoint, status = 3) // ChainLocked
        assertEquals(3, db.assetLockDao().getByOutPointHex(hex)!!.statusRaw)

        // The guard is narrow: non-terminal statuses legitimately move both
        // ways, so they stay last-write-wins.
        persistAssetLock(outpoint, status = 1)
        assertEquals(1, db.assetLockDao().getByOutPointHex(hex)!!.statusRaw)
    }

    @Test
    fun shouldRetainAConsumedAssetLockThroughAStaleRemoval() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 63 }, 0)
        persistAssetLock(outpoint, status = 4)

        handler.onChangesetBegin(walletId)
        assertEquals(0, handler.onPersistAssetLockRemoval(walletId, outpoint))
        assertEquals(0, handler.onChangesetEnd(walletId, success = true))

        // Retained for historical lookup: the only removal emitter
        // (`untrack_asset_lock`) targets rejected Built rows, so a removal
        // reaching a consumed row is by construction a stale write.
        val row = db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint))
        assertNotNull(row)
        assertEquals(4, row!!.statusRaw)
    }

    @Test
    fun shouldStillRemoveANonConsumedAssetLock() = runTest {
        val outpoint = makeOutpoint(ByteArray(32) { 64 }, 0)
        persistAssetLock(outpoint, status = 0) // Built

        handler.onChangesetBegin(walletId)
        handler.onPersistAssetLockRemoval(walletId, outpoint)
        handler.onChangesetEnd(walletId, success = true)

        assertNull(db.assetLockDao().getByOutPointHex(encodeOutPointHex(outpoint)))
    }

    // ── Identity sweep vs marketplace column authority ────────────────
    //
    // Swift parity with `upsertDPNSNames`
    // (PlatformWalletPersistenceHandler.swift:1912-1941). The identity
    // snapshot owns `isOwned` / `acquiredAt` / `label`; the marketplace
    // reconciliation lane owns `documentId` / price / sale status /
    // counterparty. Neither may overwrite the other's columns.

    /** Commit one canonical identity snapshot carrying exactly [names]. */
    private fun persistIdentitySnapshot(identityId: ByteArray, vararg names: String) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, false, 0, 0, true, walletId,
            names.toList().toTypedArray(), LongArray(names.size), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    /** Commit one marketplace row for [documentId]. */
    private fun persistMarketplaceRow(
        identityId: ByteArray,
        documentId: ByteArray,
        label: String,
        normalizedLabel: String,
        status: Byte,
        counterpartyId: ByteArray? = null,
        priceCredits: Long? = null,
    ) {
        handler.onChangesetBegin(walletId)
        handler.onPersistDpnsNameState(
            walletId = walletId,
            documentId = documentId,
            walletIdentityId = identityId,
            hasCounterparty = counterpartyId != null,
            counterpartyId = counterpartyId ?: ByteArray(32),
            label = label,
            normalizedLabel = normalizedLabel,
            normalizedParentDomainName = "dash",
            hasPrice = priceCredits != null,
            priceCredits = priceCredits ?: 0,
            status = status,
            createdAtMs = 100,
            updatedAtMs = 200,
            transferredAtMs = 300,
            lastSyncedAtMs = 400,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    @Test
    fun shouldKeepAListedNameAsDepartedHistoryThroughTheIdentitySweepInsteadOfDestroyingIt() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 20 }
        val documentId = ByteArray(32) { 21 }

        persistIdentitySnapshot(identityId, "Alice")
        // Listed for sale: still owned, and marketplace-tracked.
        persistMarketplaceRow(
            identityId, documentId, "Alice", "a11ce",
            status = 0, priceCredits = 5_000,
        )
        assertTrue(db.dpnsNameDao().getByDocumentId(documentId)!!.isOwned)

        // The label leaves the canonical set before the marketplace pass can
        // classify the departure — the unclassifiable-departure round. The
        // old sweep deleted the row here, permanently destroying the only
        // record of where the name went (Android-only; Swift never did).
        persistIdentitySnapshot(identityId)

        val retained = db.dpnsNameDao().getByDocumentId(documentId)
        assertNotNull("marketplace history must survive the identity sweep", retained)
        assertFalse("a departed name must not read as owned", retained!!.isOwned)
        assertEquals(5_000L, retained.priceCredits)
        assertEquals(400L, retained.marketplaceUpdatedAt)
        // ...but owned-name queries and UI selection must not surface it.
        assertTrue(db.dpnsNameDao().observeByIdentity(identityId, testnet).first().isEmpty())
    }

    @Test
    fun shouldKeepASoldNameWithItsCounterpartyThroughTheIdentitySweep() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 22 }
        val documentId = ByteArray(32) { 23 }
        val buyerId = ByteArray(32) { 24 }

        persistIdentitySnapshot(identityId, "Bob")
        persistMarketplaceRow(
            identityId, documentId, "Bob", "b0b",
            status = 1, counterpartyId = buyerId,
        )

        persistIdentitySnapshot(identityId)

        val retained = db.dpnsNameDao().getByDocumentId(documentId)
        assertNotNull(retained)
        assertFalse(retained!!.isOwned)
        assertEquals(1, retained.saleStatusRaw)
        assertTrue(buyerId.contentEquals(retained.counterpartyIdentityId!!))
    }

    @Test
    fun shouldStillDeleteLabelCacheRowsWithNoMarketplaceHistoryOnTheIdentitySweep() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 25 }

        persistIdentitySnapshot(identityId, "Alice", "Bob")
        assertEquals(2, db.dpnsNameDao().getAllByIdentity(identityId).size)

        persistIdentitySnapshot(identityId, "Alice")

        // No documentId attached → a pure stale label-cache row, removed
        // entirely (unchanged behavior).
        assertEquals(
            listOf("Alice"),
            db.dpnsNameDao().getAllByIdentity(identityId).map { it.label },
        )
    }

    @Test
    fun shouldLeaveAnotherNetworksNamesOfTheIdentityAloneOnTheIdentitySweep() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 26 }
        val mainnet = 0
        persistIdentitySnapshot(identityId, "Alice")
        // The same identity row also holds a name another network's manager stored.
        db.dpnsNameDao().upsert(
            DpnsNameEntity(
                networkRaw = mainnet,
                label = "Carol",
                normalizedLabel = "car01",
                identityId = identityId,
            ),
        )

        persistIdentitySnapshot(identityId)

        // The testnet snapshot swept only its own network's label.
        val left = db.dpnsNameDao().getAllByIdentity(identityId)
        assertEquals(listOf("Carol"), left.map { it.label })
        assertEquals(mainnet, left.single().networkRaw)
        assertTrue(left.single().isOwned)
    }

    // ── Bounded tombstone lifetime ────────────────────────────────────

    /** One committed round: synced height + (optionally) chainlock bytes. */
    private fun headerRound(
        h: PlatformWalletPersistenceHandler,
        synced: Int,
        chainLockBytes: ByteArray = ByteArray(84) { 9 },
    ) {
        h.onChangesetBegin(walletId)
        h.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = synced,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = chainLockBytes,
        )
        h.onChangesetEnd(walletId, success = true)
    }

    /**
     * One committed round delivering the numeric chainlock height, the way
     * the JNI bridge does — its own slot, after the header's.
     */
    private fun chainLockHeightRound(h: PlatformWalletPersistenceHandler, height: Int) {
        h.onChangesetBegin(walletId)
        h.onWalletChangesetChainLockHeight(walletId, height)
        h.onChangesetEnd(walletId, success = true)
    }

    /**
     * Record a loser spending [outpoint] (funding unknown), then sweep it
     * in the given winner context — a mined height (default 400) leaves
     * the block-context tombstone the collection tests reason about, -1
     * (an IS-locked, unmined winner) leaves the same tombstone unstamped,
     * which the collector never touches.
     */
    private fun seedSweptTombstone(
        outpoint: ByteArray,
        loser: ByteArray,
        winner: ByteArray,
        winnerMinedHeight: Int = 400,
    ) {
        recordMempoolSpend(loser, outpoint)
        sweepRound(walletId, listOf(loser), winner, winnerMinedHeight = winnerMinedHeight)
    }

    @Test
    fun aSweptTombstoneIsCollectedAtFinalityAndNotBefore() = runTest {
        // The attacker-shaped row: a swept incoming payment's foreign input
        // leaves a pending tombstone that never drains — no funding TXO
        // ever arrives — and before the collector existed it was permanent,
        // growable one row per input by repeatedly double-spending payments
        // at this wallet. The collector deletes it exactly when the
        // chainlock finality boundary min(chainlockHeight, syncedHeight)
        // reaches the WINNER'S mined height — no observation-age margin:
        // the stamp is the winner's own height, carried on the sweep event
        // itself, so nothing here guesses when the winner mined.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 71 }
        val p = makeOutpoint(fundingTxid, 0)
        seedSweptTombstone(p, ByteArray(32) { 72 }, ByteArray(32) { 73 }, winnerMinedHeight = 400)

        val tombstone = db.documentDao().getPendingInputsByOutpoint(p).single()
        assertTrue("sanity: the sweep flagged the row", tombstone.isSweptTombstone)
        assertEquals(
            "the tombstone is stamped with the winner's own mined height, " +
                "not any observation watermark",
            400, tombstone.winnerMinedHeight,
        )

        // Chainlocks race far ahead; the filter scan is one block short of
        // the winner — the boundary has not reached the spend, so the
        // funding output could still be delivered by the unscanned range.
        chainLockHeightRound(handler, 10_000)
        headerRound(handler, 399)
        assertEquals(
            "boundary min(10000, 399) = 399 is below the winner's height 400 — the hold stays",
            1, db.documentDao().getPendingInputsByOutpoint(p).size,
        )

        headerRound(handler, 400)
        assertTrue(
            "the boundary reaching the winner's height collects the row — no margin",
            db.documentDao().getPendingInputsByOutpoint(p).isEmpty(),
        )
    }

    @Test
    fun aSweptTombstoneOutlivesAnySyncProgressWithoutAChainLockHeight() = runTest {
        // Synced height alone is not finality — and neither is the mere
        // PRESENCE of chainlock bytes on the wallet row: the bincode blob
        // is opaque here, so "bytes exist" proves nothing about WHICH
        // block is final (the unsound gate the review flagged). Every
        // round below carries chainlock bytes; only the numeric height
        // delivered by onWalletChangesetChainLockHeight supplies a
        // boundary, and the moment one lands the finalized stamp collects.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        headerRound(handler, 100)

        val fundingTxid = ByteArray(32) { 74 }
        val p = makeOutpoint(fundingTxid, 0)
        seedSweptTombstone(p, ByteArray(32) { 75 }, ByteArray(32) { 76 }, winnerMinedHeight = 400)

        headerRound(handler, 100_000)
        assertEquals(
            "chainlock bytes are on record but no numeric height is — the " +
                "hold outlasts any amount of synced-height progress",
            1, db.documentDao().getPendingInputsByOutpoint(p).size,
        )

        chainLockHeightRound(handler, 100_000)
        assertTrue(
            "the first numeric chainlock height supplies the boundary and " +
                "the finalized stamp collects",
            db.documentDao().getPendingInputsByOutpoint(p).isEmpty(),
        )
    }

    @Test
    fun aDrainedClaimIsImmuneToTheCollector() = runTest {
        // The genuine claim the tombstone exists for: its funding TXO
        // arrives, the drain moves the hold onto the TXO row
        // (supersededByTxid) and deletes the pending rows — so no amount of
        // later sync progress may touch the materialised hold.
        seedWalletWithAddress(walletId, "yFundAddr")
        headerRound(handler, 100)

        val fundingTxid = ByteArray(32) { 77 }
        val p = makeOutpoint(fundingTxid, 0)
        val winner = ByteArray(32) { 79 }
        seedSweptTombstone(p, ByteArray(32) { 78 }, winner, winnerMinedHeight = 400)
        assertEquals(
            "sanity: held, undrained, stamped with the winner's height",
            400, db.documentDao().getPendingInputsByOutpoint(p).single().winnerMinedHeight,
        )

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        headerRound(handler, 10_000)
        chainLockHeightRound(handler, 10_000)

        val coin = db.txoDao().getByOutpoint(p)
        assertNotNull("the materialised claim's row survives collection", coin)
        assertTrue("still held spent by the winner's claim", coin!!.isSpent)
        assertTrue(winner.contentEquals(coin.supersededByTxid))
    }

    @Test
    fun aTombstoneWithoutAWinnerHeightIsNeverCollected() = runTest {
        // A tombstone with a NULL stamp is never collected. The
        // mempool-context sweep path writes exactly this shape — an
        // IS-locked, unmined winner has no finality horizon to stamp —
        // and legacy rows (the v10 → v11 migration leaves pre-existing
        // tombstones NULL) read identically. With no proof of finality
        // the safe reading is to hold it forever rather than guess it
        // collectible.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 80 }
        val p = makeOutpoint(fundingTxid, 0)
        // The real writer: an IS-context sweep of a loser whose funding
        // TXO never arrived.
        seedSweptTombstone(p, ByteArray(32) { 81 }, ByteArray(32) { 82 }, winnerMinedHeight = -1)

        // Two rounds, not one: a back-filling collector (the rejected
        // design) would stamp the row on the first round and collect it
        // on the second.
        chainLockHeightRound(handler, 1_000_000)
        headerRound(handler, 1_000_000)
        headerRound(handler, 1_000_010)
        val row = db.documentDao().getPendingInputsByOutpoint(p).single()
        assertNull(
            "no winner height, no proof of finality — the hold outlasts any boundary",
            row.winnerMinedHeight,
        )
        assertTrue(row.isSweptTombstone)
    }

    // ── TXO-store reconcile (the job-flower change-drop repair) ───────

    private val changeTxid = ByteArray(32) { 7 }
    private val reconcileTip = 1_536_950

    @Test
    fun reconcileHealsMissingChangeTxoAndLeavesNetAmountAlone() = runTest {
        // A send record born blind to its own change output: netAmount
        // persisted as the full input value (the job-flower 6cef55ab…
        // shape) and NO txos row for the change.
        db.transactionDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.TransactionEntity(
                txid = changeTxid,
                transactionData = byteArrayOf(1, 2, 3),
                netAmount = -1_000_010_000L,
            ),
        )

        saveReconcileAddress(attributeUnownedTxos(walletId))
        val report = handler.reconcileInventory(
            inventoryJson(rows = listOf(engineRowJson(changeTxid, vout = 1, amount = 989_009_773L))),
        )

        assertEquals(1, report.inserted)
        assertEquals(989_009_773L, report.insertedDuffs)

        val row = db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 1))
        assertNotNull(row)
        assertFalse(row!!.isSpent)
        assertEquals(989_009_773L, row.amount)
        assertTrue(row.isConfirmed)

        // The stored netAmount is NOT mutated: the record may already carry
        // the corrected net (a corrective callback racing this sweep), and
        // blind addition double-credits. The event pipeline owns net
        // correctness.
        assertEquals(
            -1_000_010_000L,
            db.transactionDao().getByTxid(changeTxid)!!.netAmount,
        )
    }

    @Test
    fun aRepointedTombstoneIsRestampedToTheLaterSweep() = runTest {
        // A chained sweep that re-points a still-unfunded claim to a new
        // BLOCK-CONTEXT winner also re-stamps it with THAT winner's mined
        // height: the claim now belongs to a spend anchored at a later
        // block, and its collection horizon moves with it.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 86 }
        val p = makeOutpoint(fundingTxid, 0)
        val firstLoser = ByteArray(32) { 87 }
        val secondLoser = ByteArray(32) { 88 }
        val finalWinner = ByteArray(32) { 89 }
        seedSweptTombstone(p, firstLoser, secondLoser, winnerMinedHeight = 400)
        assertEquals(
            "sanity: stamped with the first winner's mined height",
            400, db.documentDao().getPendingInputsByOutpoint(p).single().winnerMinedHeight,
        )

        // The first winner's own record, then its sweep — mined 50 blocks
        // later — the carry-forward path that re-points the earlier
        // tombstone.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_091,
            p, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(secondLoser), finalWinner, emptyList(), 450)
        handler.onChangesetEnd(walletId, success = true)

        val rows = db.documentDao().getPendingInputsByOutpoint(p)
        assertTrue("sanity: the claim survives the chained sweep", rows.isNotEmpty())
        for (row in rows) {
            assertTrue(row.isSweptTombstone)
            assertTrue(finalWinner.contentEquals(row.spendingTxid))
            assertEquals(
                "re-pointed ⇒ re-stamped to the later WINNER'S mined height",
                450, row.winnerMinedHeight,
            )
        }
    }

    @Test
    fun aBlockContextTombstoneOutlivesUnrelatedAdvancementBelowItsWinnersHeight() = runTest {
        // The reviewer's unrelated-advancement scenario: the chainlock can
        // run arbitrarily far ahead, but while the synced height sits
        // below the winner's mined height the boundary has not reached the
        // spend and the hold must survive — the funding output could still
        // be delivered by the unscanned range. It collects the moment the
        // scan catches up.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 111 }
        val p = makeOutpoint(fundingTxid, 0)
        seedSweptTombstone(p, ByteArray(32) { 112 }, ByteArray(32) { 113 }, winnerMinedHeight = 400)

        // Chainlocks race ahead by thousands of blocks; the filter scan
        // has only reached one block short of the winner.
        chainLockHeightRound(handler, 10_400)
        headerRound(handler, 399)
        assertEquals(
            "min(chainlock, synced) = 399 is below the winner's height 400 — any " +
                "amount of unrelated chainlock progress must not collect the hold",
            1, db.documentDao().getPendingInputsByOutpoint(p).size,
        )

        headerRound(handler, 400)
        assertTrue(
            "the scan reaching the winner's height completes the boundary and collects",
            db.documentDao().getPendingInputsByOutpoint(p).isEmpty(),
        )
    }

    @Test
    fun shouldNotClobberMarketplaceColumnsWhenAnIdentitySnapshotStillCarriesTheLabel() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 26 }
        val documentId = ByteArray(32) { 27 }
        val recipientId = ByteArray(32) { 28 }

        persistIdentitySnapshot(identityId, "Carol")
        persistMarketplaceRow(
            identityId, documentId, "Carol", "car01",
            status = 2, counterpartyId = recipientId, priceCredits = 9_000,
        )

        // A later identity flush still carries the label — the two lanes
        // disagree for a round. The canonical branch refreshes only
        // acquiredAt/label (+ isOwned); it used to blank saleStatusRaw and
        // counterpartyIdentityId on every such flush.
        persistIdentitySnapshot(identityId, "Carol")

        val row = db.dpnsNameDao().getByDocumentId(documentId)
        assertNotNull(row)
        assertEquals(2, row!!.saleStatusRaw)
        assertTrue(recipientId.contentEquals(row.counterpartyIdentityId!!))
        assertEquals(9_000L, row.priceCredits)
        assertEquals(300L, row.documentTransferredAtMs)
        assertTrue("the identity lane still asserts ownership", row.isOwned)
    }

    // ── isLocal: wallet-link promotion + load-path heal ───────────────
    //
    // Swift parity with `persistIdentities`
    // (PlatformWalletPersistenceHandler.swift:1827-1829) and
    // `healIdentityIsLocalFlags` (:4688, called from loadWalletList :4719).

    @Test
    fun shouldMarkAPersisterCreatedWalletLinkedIdentityLocal() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 30 }

        persistIdentitySnapshot(identityId)

        val row = db.identityDao().getByIdentityId(identityId)!!
        assertTrue(walletId.contentEquals(row.walletId!!))
        assertTrue("a wallet's own identity is always local", row.isLocal)
    }

    @Test
    fun shouldKeepAnObservedOutOfWalletIdentityNonLocal() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 31 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, false, 0, 0, false, ByteArray(32),
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)

        val row = db.identityDao().getByIdentityId(identityId)!!
        assertNull(row.walletId)
        assertFalse("an observed identity is not local", row.isLocal)
    }

    @Test
    fun shouldPromoteAnAlreadyPersistedIdentityToLocalOnLaterWalletLinkage() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val identityId = ByteArray(32) { 32 }

        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, false, 0, 0, false, ByteArray(32),
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)
        assertFalse(db.identityDao().getByIdentityId(identityId)!!.isLocal)

        // The wallet relationship attaches on a later flush — promote.
        persistIdentitySnapshot(identityId)

        assertTrue(db.identityDao().getByIdentityId(identityId)!!.isLocal)
    }

    @Test
    fun shouldHealLegacyIsLocalFalseOnWalletLinkedRowsOnlyDuringLoad() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val legacyOwned = ByteArray(32) { 33 }
        val manualAdd = ByteArray(32) { 34 }
        val observed = ByteArray(32) { 35 }

        // Rows exactly as the pre-fix persister wrote them: a constant
        // `false` even on the wallet's own identities.
        db.identityDao().upsert(
            IdentityEntity(
                identityId = legacyOwned,
                networkRaw = testnet,
                walletId = walletId,
                isLocal = false,
            ),
        )
        db.identityDao().upsert(
            IdentityEntity(
                identityId = manualAdd,
                networkRaw = testnet,
                walletId = null,
                isLocal = true,
            ),
        )
        db.identityDao().upsert(
            IdentityEntity(
                identityId = observed,
                networkRaw = testnet,
                walletId = null,
                isLocal = false,
            ),
        )

        handler.onLoadWalletList()

        assertTrue(
            "a wallet-linked legacy row is promoted",
            db.identityDao().getByIdentityId(legacyOwned)!!.isLocal,
        )
        assertTrue(
            "a manual add (no wallet link) keeps its flag",
            db.identityDao().getByIdentityId(manualAdd)!!.isLocal,
        )
        assertFalse(
            "an observed row is never promoted",
            db.identityDao().getByIdentityId(observed)!!.isLocal,
        )

        // Promote-only and idempotent: a second pass matches nothing.
        assertEquals(0, db.identityDao().healIsLocalFlags())
    }

    @Test
    fun aMempoolContextSweepPreservesAnUnstampedTombstone() = runTest {
        // A mempool-context sweep — an InstantSend-locked winner that has
        // not mined — preserves an UNSTAMPED tombstone for every
        // held-but-unfunded input. Under DIP-10 the IS lock alone settles
        // those inputs: upstream deletes the loser and retains them in the
        // account's `spent_outpoints`, a hold with no height that no
        // record survives to rebuild (the winner need not be
        // wallet-relevant). The tombstone is that hold's only durable
        // carrier — CORE_SWEEP_REMOVAL requires every non-released input
        // to keep a durable spend claim before its funding TXO
        // materializes — and it is unstamped because an IS-locked winner
        // has no mining deadline, so no boundary may ever collect it.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        for (i in 0 until 3) {
            val p = makeOutpoint(ByteArray(32) { (114 + i).toByte() }, 0)
            seedSweptTombstone(
                p,
                ByteArray(32) { (117 + i).toByte() },
                ByteArray(32) { (120 + i).toByte() },
                winnerMinedHeight = -1,
            )
            val row = db.documentDao().getPendingInputsByOutpoint(p).single()
            assertTrue(
                "an unmined IS-locked winner must leave a held tombstone for input #$i",
                row.isSweptTombstone,
            )
            assertNull("and it carries no finality stamp", row.winnerMinedHeight)
        }
        // Arbitrary chainlock/height advancement never collects an
        // unstamped hold — two rounds, so a back-filling collector would
        // be caught too.
        chainLockHeightRound(handler, 1_000_000)
        headerRound(handler, 1_000_000)
        headerRound(handler, 1_000_010)
        assertEquals(
            "every unstamped hold outlasts any boundary — only funding " +
                "materialization, a block-context re-stamp, or a release resolves one",
            3L, db.documentDao().countPendingInputs().first(),
        )
    }

    @Test
    fun aMempoolContextSweepStillSpendMarksAMaterialisedCoin() = runTest {
        // The mempool-context sweep still spend-marks a coin that HAS
        // materialised: the row carries real funding data, so holding it
        // costs nothing an attacker controls, and the winner's eventual
        // block delivery is the durable evidence. Only the never-funded
        // tombstone is what the mempool path refuses to create.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 123 }
        val p = makeOutpoint(fundingTxid, 0)
        val loser = ByteArray(32) { 124 }
        val winner = ByteArray(32) { 125 }

        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, fundingTxid, ByteArray(10) { 4 }, 2, 100, ByteArray(32) { 7 },
            1_700_000_000, 0, "Standard", 0, 50_000, 0, false, "", 1_699_999_000,
            ByteArray(0), 0,
        )
        handler.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        handler.onChangesetEnd(walletId, success = true)

        seedSweptTombstone(p, loser, winner, winnerMinedHeight = -1)

        val coin = db.txoDao().getByOutpoint(p)!!
        assertTrue(
            "a materialised coin is spend-marked by the IS-locked winner",
            coin.isSpent,
        )
        assertTrue(winner.contentEquals(coin.supersededByTxid))
        assertTrue(
            "and no pending tombstone rides alongside the real row",
            db.documentDao().getPendingInputsByOutpoint(p).isEmpty(),
        )
        assertTrue(handler.onLoadWalletList().single().utxos.isEmpty())
    }

    @Test
    fun aFundingOutputArrivingAfterAMempoolSweepAndRestartLandsSpent() = runTest {
        // The reviewer's named regression: an IS-locked winner sweeps on
        // the mempool path and never mines, the app restarts, chainlocks
        // and heights advance arbitrarily, and only then is the funding
        // output delivered. Under DIP-10 the IS lock already settled that
        // input — upstream deleted the loser and retained the hold in the
        // account's `spent_outpoints`, a set rebuilt from records on load
        // that no surviving record can reconstruct. The unstamped
        // tombstone is the claim's only durable carrier, so the funding
        // delivery must drain INTO it and land spent: crediting the coin
        // would hand coin selection an outpoint the network has provably
        // consumed.
        seedWalletWithAddress(walletId, "yFundAddr")

        val fundingTxid = ByteArray(32) { 126 }
        val p = makeOutpoint(fundingTxid, 0)
        val winner = ByteArray(32) { 0x7F }
        seedSweptTombstone(p, ByteArray(32) { 127 }, winner, winnerMinedHeight = -1)
        val tombstone = db.documentDao().getPendingInputsByOutpoint(p).single()
        assertTrue("sanity: the mempool-context sweep left a tombstone", tombstone.isSweptTombstone)
        assertNull("unstamped — no finality horizon exists", tombstone.winnerMinedHeight)

        // Restart: a fresh handler bound to the same underlying store —
        // this suite's restart idiom (see
        // sweptSpendBeforeFundingSurvivesRestartAndStaysSpentWhenFunded).
        val restarted = newHandler()

        // Arbitrary chainlock/height advancement while the winner stays
        // unmined — none of it may collect the unstamped hold.
        headerRound(restarted, 25_000)
        restarted.onChangesetBegin(walletId)
        restarted.onWalletChangesetChainLockHeight(walletId, 25_000)
        restarted.onChangesetEnd(walletId, success = true)
        assertEquals(
            "the unstamped hold survives the restart and every boundary",
            1, db.documentDao().getPendingInputsByOutpoint(p).size,
        )

        // The funding output is finally delivered and classified: it must
        // drain into the tombstone and stay spent.
        restarted.onChangesetBegin(walletId)
        restarted.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 50_000, "yFundAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )
        restarted.onChangesetEnd(walletId, success = true)

        val coin = db.txoDao().getByOutpoint(p)
        assertNotNull(coin)
        assertTrue(
            "an input the IS-locked winner consumed must never come back " +
                "spendable — the sweep's claim outlives the restart",
            coin!!.isSpent,
        )
        assertTrue(
            "held by the winner the sweep named",
            winner.contentEquals(coin.supersededByTxid),
        )
        assertTrue(
            "the claim drained into the TXO row",
            db.documentDao().getPendingInputsByOutpoint(p).isEmpty(),
        )
        assertTrue(
            "a spent coin never reaches the restored UTXO set",
            restarted.onLoadWalletList().single().utxos.isEmpty(),
        )
    }

    @Test
    fun aMempoolRepointedTombstoneKeepsItsBlockContextStamp() = runTest {
        // The IS-locked half of the chained case: an unmined winner
        // re-points the claim but must NOT disturb the earlier
        // block-context stamp — upstream's observed-spend entry is never
        // retracted by an unconfirmed conflict. Collection at the retained
        // height stays sound (the funding output is mined at or below the
        // FIRST spender's height regardless of who claims the coin now),
        // so the row still collects at that boundary.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 106 }
        val p = makeOutpoint(fundingTxid, 0)
        val firstLoser = ByteArray(32) { 107 }
        val secondLoser = ByteArray(32) { 108 }
        val finalWinner = ByteArray(32) { 109 }
        seedSweptTombstone(p, firstLoser, secondLoser, winnerMinedHeight = 400)

        // The first winner is evicted by an IS-locked, unmined conflict
        // that also claims the unfunded input.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_092,
            p, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(secondLoser), finalWinner, emptyList(), -1)
        handler.onChangesetEnd(walletId, success = true)

        val rows = db.documentDao().getPendingInputsByOutpoint(p)
            .filter { it.isSweptTombstone }
        assertTrue("sanity: the tombstone survives the chained sweep", rows.isNotEmpty())
        for (row in rows) {
            assertTrue(
                "an unmined winner re-points the claim",
                finalWinner.contentEquals(row.spendingTxid),
            )
            assertEquals(
                "without touching the earlier block-context stamp",
                400, row.winnerMinedHeight,
            )
        }

        chainLockHeightRound(handler, 10_000)
        headerRound(handler, 400)
        assertTrue(
            "the retained stamp still bounds the row: the funding output sits at " +
                "or below the first spender's height, so the boundary reaching it " +
                "proves delivery-or-never",
            db.documentDao().getPendingInputsByOutpoint(p)
                .none { it.isSweptTombstone },
        )
    }

    @Test
    fun anUnstampedTombstoneRestampedByABlockContextSweepBecomesCollectible() = runTest {
        // The other direction of the chained case: an UNSTAMPED hold
        // (IS-context sweep) re-pointed by a later BLOCK-context sweep
        // gains that winner's stamp — the claim now belongs to a spend
        // anchored in a real block, so it enters the collectible set and
        // the boundary reaching the new winner's height collects it. One
        // of the three resolution channels that bound the unstamped
        // population.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)

        val fundingTxid = ByteArray(32) { 115 }
        val p = makeOutpoint(fundingTxid, 0)
        val firstLoser = ByteArray(32) { 116 }
        val secondLoser = ByteArray(32) { 118 }
        val finalWinner = ByteArray(32) { 119 }
        seedSweptTombstone(p, firstLoser, secondLoser, winnerMinedHeight = -1)
        assertNull(
            "sanity: held and unstamped",
            db.documentDao().getPendingInputsByOutpoint(p).single().winnerMinedHeight,
        )

        // The IS-locked first winner is itself beaten by a mined conflict
        // still claiming the unfunded input.
        handler.onChangesetBegin(walletId)
        recordTransaction(
            handler,
            walletId, secondLoser, ByteArray(10) { 5 }, 0, 0, ByteArray(32),
            0, 1, "Standard", 0, -40_000, 0, false, "", 1_700_000_093,
            p, 1,
        )
        handler.onChangesetEnd(walletId, success = true)
        handler.onChangesetBegin(walletId)
        sweep(handler, walletId, listOf(secondLoser), finalWinner, emptyList(), 450)
        handler.onChangesetEnd(walletId, success = true)

        val rows = db.documentDao().getPendingInputsByOutpoint(p)
            .filter { it.isSweptTombstone }
        assertTrue("sanity: the claim survives the chained sweep", rows.isNotEmpty())
        for (row in rows) {
            assertEquals(
                "the block-context re-point stamps the previously unstamped hold",
                450, row.winnerMinedHeight,
            )
        }

        chainLockHeightRound(handler, 10_000)
        headerRound(handler, 450)
        assertTrue(
            "once stamped, the ordinary finality boundary collects the row",
            db.documentDao().getPendingInputsByOutpoint(p).none { it.isSweptTombstone },
        )
    }

    @Test
    fun onWalletChangesetChainLockHeightStoresMonotonicMaxOnTheWalletRow() = runTest {
        // The numeric chainlock height is the finality half of the
        // collection boundary, so a stale round's chainlock must never
        // lower it — monotonic max, matching the SQLite store's
        // `upsert_sync_state`.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        assertNull(
            "no height on record until the slot fires",
            db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight,
        )

        chainLockHeightRound(handler, 500)
        assertEquals(500, db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight)

        chainLockHeightRound(handler, 400)
        assertEquals(
            "a stale round must not lower the stored height",
            500, db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight,
        )

        chainLockHeightRound(handler, 600)
        assertEquals(600, db.walletDao().getByWalletId(walletId)!!.lastAppliedChainLockHeight)
    }
    /** One packed cover-set entry: owner id ‖ contact id ‖ covered-from (LE u32). */
    private fun backfillEntry(owner: Byte, contact: Byte, coveredFrom: Int): ByteArray =
        ByteArray(32) { owner } + ByteArray(32) { contact } + ByteArray(4) + byteArrayOf(
            (coveredFrom and 0xFF).toByte(),
            ((coveredFrom shr 8) and 0xFF).toByte(),
            ((coveredFrom shr 16) and 0xFF).toByte(),
            ((coveredFrom shr 24) and 0xFF).toByte(),
        )

    /**
     * dashpay/platform#4302: the DashPay backfill record is a whole-record
     * replace of the three `wallets.dashPayBackfill*` columns, written on
     * the same round as the lowered `syncedHeight` the rescan carries. A
     * later record replaces the earlier one outright — a contact the new
     * record no longer lists is gone, never merged back — and the cover set
     * is stored byte-for-byte so native reads back exactly what it wrote.
     */
    @Test
    fun onWalletChangesetDashPayBackfillReplacesTheRecordOnTheWalletRow() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val row = db.walletDao().getByWalletId(walletId)!!
        assertNull("no record until the slot fires", row.dashPayBackfillFloor)
        assertNull(row.dashPayBackfillRewoundFrom)
        assertNull(row.dashPayBackfillCovered)

        val first = backfillEntry(1, 2, 2_167_092) + backfillEntry(1, 3, 2_300_000)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 2_167_092,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        assertEquals(
            0,
            handler.onWalletChangesetDashPayBackfill(walletId, 2_167_092, 2_537_092, first, 2),
        )
        handler.onChangesetEnd(walletId, success = true)

        val stored = db.walletDao().getByWalletId(walletId)!!
        assertEquals("the lowered cursor lands with the record", 2_167_092, stored.syncedHeight)
        assertEquals(2_167_092, stored.dashPayBackfillFloor)
        assertEquals(2_537_092, stored.dashPayBackfillRewoundFrom)
        assertTrue(first.contentEquals(stored.dashPayBackfillCovered))

        // A later record replaces the whole cover set.
        val second = backfillEntry(1, 2, 2_167_092)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetDashPayBackfill(walletId, 2_100_000, 2_600_000, second, 1)
        handler.onChangesetEnd(walletId, success = true)
        val replaced = db.walletDao().getByWalletId(walletId)!!
        assertEquals(2_100_000, replaced.dashPayBackfillFloor)
        assertEquals(2_600_000, replaced.dashPayBackfillRewoundFrom)
        assertTrue(second.contentEquals(replaced.dashPayBackfillCovered))
        assertEquals("sibling columns are untouched", 2_167_092, replaced.syncedHeight)
    }

    /**
     * The record vouches for the cursor written in its round, so a round
     * that rolls back must take the record with it: a persisted record over
     * a cursor still at its high-water would tell native the backfill
     * resumed when it never started — the lossy direction. A malformed cover
     * set (not a whole number of 68-byte entries) is refused outright.
     */
    @Test
    fun onWalletChangesetDashPayBackfillRollsBackWithItsRoundAndRefusesATornCoverSet() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 2_537_092,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        handler.onChangesetEnd(walletId, success = true)

        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetHeader(
            walletId = walletId,
            hasSyncedHeight = true,
            syncedHeight = 2_167_092,
            hasBalance = false,
            confirmedDelta = 0,
            unconfirmedDelta = 0,
            immatureDelta = 0,
            lockedDelta = 0,
            lastAppliedChainLockBytes = ByteArray(0),
        )
        handler.onWalletChangesetDashPayBackfill(
            walletId, 2_167_092, 2_537_092, backfillEntry(1, 2, 2_167_092), 1,
        )
        handler.onChangesetEnd(walletId, success = false)

        val row = db.walletDao().getByWalletId(walletId)!!
        assertEquals("the rolled-back cursor stays at its committed value", 2_537_092, row.syncedHeight)
        assertNull("the rolled-back record never lands", row.dashPayBackfillFloor)
        assertNull(row.dashPayBackfillRewoundFrom)
        assertNull(row.dashPayBackfillCovered)

        handler.onChangesetBegin(walletId)
        val rc = handler.onWalletChangesetDashPayBackfill(
            walletId, 2_167_092, 2_537_092, backfillEntry(1, 2, 2_167_092).copyOf(67), 1,
        )
        handler.onChangesetEnd(walletId, success = rc == 0)
        assertTrue("a torn cover set is refused", rc != 0)
        assertNull(db.walletDao().getByWalletId(walletId)!!.dashPayBackfillFloor)
    }

    /**
     * The restore side of dashpay/platform#4302: a stored record comes back
     * on `loadWalletList` exactly as written, and a wallet with no record
     * (every pre-migration row) reports none, so native rewinds once for it
     * as it always did.
     */
    @Test
    fun loadWalletListRoundTripsTheDashPayBackfillRecord() = runTest {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        val xpub = ByteArray(78) { 30 }
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), xpub,
        )

        val before = handler.onLoadWalletList().single()
        assertFalse("no record on a fresh wallet", before.hasDashPayBackfill)
        assertEquals(0, before.dashPayBackfillFloor)
        assertEquals(0, before.dashPayBackfillRewoundFrom)
        assertEquals(0, before.dashPayBackfillCovered.size)

        val covered = backfillEntry(1, 2, 2_167_092) + backfillEntry(1, 3, 2_300_000)
        handler.onChangesetBegin(walletId)
        handler.onWalletChangesetDashPayBackfill(walletId, 2_167_092, 2_537_092, covered, 2)
        handler.onChangesetEnd(walletId, success = true)

        val after = handler.onLoadWalletList().single()
        assertTrue(after.hasDashPayBackfill)
        assertEquals(2_167_092, after.dashPayBackfillFloor)
        assertEquals(2_537_092, after.dashPayBackfillRewoundFrom)
        assertTrue(covered.contentEquals(after.dashPayBackfillCovered))
    }

    /** One engine inventory row, every field the transport carries. */
    private fun engineRowJson(
        txid: ByteArray,
        vout: Int = 0,
        amount: Long = 19_549L,
        address: String = reconcileAddress,
        scriptHex: String = reconcileScript.toHex(),
        height: Int = 1_534_921,
        isConfirmed: Boolean = true,
        isCoinbase: Boolean = false,
        typeTag: Int = 0,
        txidHex: String = txid.toHex(),
        /** The DashPay identity halves, as hex; absent for every other account. */
        identities: Pair<String, String>? = null,
        /** The engine's verdict on the row: whether the store may heal it. */
        healVerdict: Int = healEligible,
    ): String =
        """{"typeTag":$typeTag,"standardTag":0,"index":0,"registrationIndex":0,"keyClass":0,""" +
            identities.let { if (it == null) "" else """"userIdentityId":"${it.first}","friendIdentityId":"${it.second}",""" } +
            """"txid":"$txidHex","vout":$vout,""" +
            """"amount":$amount,"address":"$address","scriptHex":"$scriptHex",""" +
            """"height":$height,"isConfirmed":$isConfirmed,"isInstantlocked":false,""" +
            """"isCoinbase":$isCoinbase,"isLocked":false,"healVerdict":$healVerdict}"""

    private val healEligible = PlatformWalletPersistenceHandler.TXO_HEAL_VERDICT_ELIGIBLE
    private val healImmature = PlatformWalletPersistenceHandler.TXO_HEAL_VERDICT_IMMATURE
    private val healInvalid = PlatformWalletPersistenceHandler.TXO_HEAL_VERDICT_INVALID

    /** A whole inventory for [FakeEngine]: the engine's coins, the outpoints
     *  it proves spent, and the ones it says the store misfiled. */
    private fun inventoryJson(
        rows: List<String> = emptyList(),
        spent: List<Pair<ByteArray, Int>> = emptyList(),
        notOwned: List<Pair<ByteArray, Int>> = emptyList(),
    ): String {
        fun keys(list: List<Pair<ByteArray, Int>>) =
            list.joinToString(",") { (txid, vout) -> """{"txid":"${txid.toHex()}","vout":$vout}""" }
        return """{"utxos":[${rows.joinToString(",")}],"spent":[${keys(spent)}],""" +
            """"notOwned":[${keys(notOwned)}]}"""
    }

    private val reconcileAddress = "yStxXHHzhAx58JhaPBNhn3xsH93UwBM2nd"
    private val reconcileScript = byteArrayOf(0x76, 0xa9.toByte(), 0x14) + ByteArray(20) { 0x5b } +
        byteArrayOf(0x88.toByte(), 0xac.toByte())

    /** A wallet whose BIP44 account owns [reconcileAddress] — what a real
     *  wallet load leaves behind, and what the restore loader needs. */
    private suspend fun seedReconcileWallet(wallet: ByteArray = walletId, address: String = reconcileAddress) {
        seedWalletWithAddress(wallet, address)
    }

    /** Save the `core_addresses` row for [address] under [accountId], as a
     *  real wallet load leaves it. The heal pass refuses a coin whose
     *  address has no saved row. */
    private suspend fun saveReconcileAddress(accountId: Long, address: String = reconcileAddress) =
        saveCoreAddress(accountId, address)

    /** An unspent, confirmed row of [wallet] for `txid:vout`, owned through
     *  the address projection exactly as the changeset path writes it. */
    private fun seedUnspentTxo(
        txid: ByteArray,
        vout: Int = 0,
        amount: Long = 19_549L,
        wallet: ByteArray = walletId,
        address: String = reconcileAddress,
        height: Int = 2_391_743,
    ) {
        assertEquals(
            0,
            handler.onWalletChangesetUtxoAdded(
                wallet, txid, vout, amount, address, reconcileScript, height,
                false, true, false, false,
            ),
        )
    }

    /** Mark the stored row for `txid:vout` spent, as a settled spend leaves it. */
    private suspend fun markStoredSpent(txid: ByteArray, vout: Int = 0) {
        db.txoDao().upsert(db.txoDao().getByOutpoint(makeOutpoint(txid, vout))!!.copy(isSpent = true))
    }

    private suspend fun storedIsSpent(txid: ByteArray, vout: Int = 0): Boolean =
        db.txoDao().getByOutpoint(makeOutpoint(txid, vout))!!.isSpent

    private suspend fun pendingClaims(txid: ByteArray, vout: Int = 0) =
        db.documentDao().getPendingInputsByOutpoint(makeOutpoint(txid, vout)).size

    private fun restoredUtxoCount(h: PlatformWalletPersistenceHandler = handler): Int =
        h.onLoadWalletList().single { it.walletId.contentEquals(walletId) }.utxos.size

    /**
     * One run of [walletId] against [engine], wired the way the manager
     * wires the native side: [FakeEngine.begin] says where the run starts,
     * and the reads, the applied reports, the release and the stale-page
     * rule are the engine's own. [healPage] / [classifyOutpoints] swap the
     * answer of a read (the fake still does its bookkeeping: the budget,
     * the page it names, the guard), to fail it, stall it, or race a round
     * against it; null leaves the fake's answer.
     */
    private suspend fun PlatformWalletPersistenceHandler.reconcileWith(
        engine: FakeEngine = FakeEngine(inventoryJson()),
        pageSize: Int = 2,
        isCancelled: () -> Boolean = { false },
        healPage: (suspend (served: String) -> String?)? = null,
        classifyOutpoints: (suspend (queriesJson: String, verdicts: ByteArray) -> ByteArray?)? = null,
    ): PlatformWalletPersistenceHandler.TxoReconcileReport {
        engine.healAnswer = healPage
        engine.classifyAnswer = classifyOutpoints
        return try {
            reconcileTxos(
                walletId = walletId,
                start = engine.begin(),
                engine = engine,
                pageSize = pageSize,
                isCancelled = isCancelled,
            )
        } finally {
            engine.healAnswer = null
            engine.classifyAnswer = null
            assertFalse("a run ends holding no engine guard", engine.held)
        }
    }

    /** Every TXO row of [wallet], spent or not — what these tests count
     *  and attribute, through the DAO's whole-wallet query. */
    private suspend fun walletTxos(wallet: ByteArray = walletId): List<TxoEntity> =
        db.txoDao().observeByWallet(wallet).first()

    /** A round that opens and commits in the gap between an engine read and its apply. */
    private fun commitARound() {
        handler.onChangesetBegin(walletId)
        handler.onChangesetEnd(walletId, success = true)
    }

    // ── 1. Positive engine evidence marks a local unspent row spent ───

    @Test
    fun aPositiveEngineVerdictFlipsTheRowAndKeepsItOutOfTheRestore() = runTest {
        // The lost-spend class (dashpay/platform#4425, rust-dashcore#992):
        // a store row unspent for a coin the engine proves spent — the
        // owning account recorded the funding, owns the script, does not
        // hold the coin, and a funds account holds a mined spender. The row
        // is marked spent with no spender invented, and the claims on it
        // are dropped.
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x71 }
        seedUnspentTxo(txid)
        db.documentDao().insertPendingInputs(
            listOf(
                PendingInputEntity(
                    outpoint = makeOutpoint(txid, 0),
                    inputIndex = 0,
                    spendingTxid = ByteArray(32) { 0x7f },
                    walletId = walletId,
                ),
            ),
        )
        assertEquals(1, restoredUtxoCount())
        val engine = FakeEngine(inventoryJson(spent = listOf(txid to 0)))

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(1, report.storeRows)
        assertEquals(1, report.flipped)
        assertEquals(19_549L, report.flippedDuffs)
        assertEquals(0, report.inserted)
        assertEquals(1, report.mutations)
        val coin = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertTrue(coin.isSpent)
        assertNull("no spender is invented", coin.spendingTxid)
        assertNull(coin.supersededByTxid)
        assertEquals("claims on a settled coin are dropped", 0, pendingClaims(txid))
        assertEquals(0, restoredUtxoCount())
        // The engine was asked about exactly this coin, with the store's
        // own account and script — the ownership it checks.
        val query = engine.queries.single()
        assertEquals(0, query["typeTag"]!!.jsonPrimitive.int)
        assertEquals(0, query["index"]!!.jsonPrimitive.int)
        assertEquals(reconcileScript.toHex(), query["scriptHex"]!!.jsonPrimitive.content)
        // Each page's guard is released after its store step and before the
        // page is reported applied; the store's last page ends the cycle.
        assertEquals(
            listOf("heal", "release", "heal applied", "classify", "release", "classify applied null"),
            engine.events,
        )
    }

    @Test
    fun aVerdictReadBeforeAnInterveningRoundIsRefusedAndThePageReclassified() = runTest {
        // The engine is asked outside the exclusion lock and the verdict is
        // applied under it; a round that opens AND commits in that gap can
        // re-credit the very coin (a reorg of its spender hands it back in
        // `utxos_added`). The apply refuses a verdict read before that
        // round, and the page is classified again against the store as it
        // is now — here the engine holds the coin again, so nothing flips.
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x72 }
        seedUnspentTxo(txid)
        var classifyCalls = 0
        val engine = FakeEngine(inventoryJson())

        val report = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, _ ->
                classifyCalls++
                if (classifyCalls == 1) {
                    commitARound()
                    byteArrayOf(PlatformWalletPersistenceHandler.OUTPOINT_CLASS_KNOWN_UNCREDITED)
                } else {
                    byteArrayOf(PlatformWalletPersistenceHandler.OUTPOINT_CLASS_UNSPENT)
                }
            },
        )

        assertTrue(report.completed)
        assertEquals("the first verdict was read before the round and refused", 1, report.staleRetries)
        assertEquals("the page is classified again after the refusal", 2, classifyCalls)
        assertEquals("the engine's stale-page rule was asked once", listOf(1), engine.staleAsks)
        assertEquals(
            "the stale page is released and read again, never reported",
            listOf("classify", "release", "classify", "release", "classify applied null"),
            engine.events.drop(3),
        )
        assertEquals(0, report.flipped)
        assertEquals(1, report.unspent)
        assertEquals(1, report.storeRows)
        assertFalse(
            "a coin the engine re-credited in the gap stays unspent",
            db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent,
        )
    }

    @Test
    fun aPageThatKeepsGoingStaleStopsTheRunIncomplete() = runTest {
        // A round commits between every read and apply: the page is
        // re-classified for as long as the engine's stale-page rule allows,
        // then the run gives up without having written anything.
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x73 }
        seedUnspentTxo(txid)
        var classifyCalls = 0
        val engine = FakeEngine(inventoryJson()).apply { staleRetryLimit = 2 }

        val report = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, _ ->
                classifyCalls++
                commitARound()
                byteArrayOf(PlatformWalletPersistenceHandler.OUTPOINT_CLASS_KNOWN_UNCREDITED)
            },
        )

        assertFalse(report.completed)
        assertFalse("a stale stop is not a budget stop", report.stoppedOnBudget)
        assertEquals("the host stops where the engine says", listOf(1, 2, 3), engine.staleAsks)
        assertEquals(3, report.staleRetries)
        assertEquals(3, classifyCalls)
        assertEquals(0, report.flipped)
        assertFalse(db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent)
        assertFalse("a page never applied is never reported", engine.events.any { it.startsWith("classify applied") })
    }

    @Test
    fun aVerdictIsNotAppliedWhileARoundIsOpenEvenBeforeItCommits() = runTest {
        // A round that has BEGUN but not yet committed in the gap between
        // the engine read and the apply has not moved the commit count, yet
        // it may already have staged the re-credit of the very coins the
        // verdict condemns. A flip landing first would outlive the round on
        // a row with a mempool spender link: the credited re-delivery keeps
        // a linked row's flag, the restore drops it while the engine holds
        // the coin, and no later run looks at a spent row again. The apply
        // refuses while the round is open; the run stops incomplete and the
        // rows are classified again once it has closed.
        seedReconcileWallet()
        val plain = ByteArray(32) { 0x74 }
        val linked = ByteArray(32) { 0x75 }
        val spender = ByteArray(32) { 0x76 }
        seedUnspentTxo(plain)
        seedUnspentTxo(linked)
        recordMempoolSpend(spender, makeOutpoint(linked, 0))
        val linkedBefore = db.txoDao().getByOutpoint(makeOutpoint(linked, 0))!!
        assertTrue("sanity: the mempool spender is linked", spender.contentEquals(linkedBefore.spendingTxid))
        assertFalse("sanity: a mempool spender does not mark the coin spent", linkedBefore.isSpent)
        assertEquals(2, restoredUtxoCount())
        var classifyCalls = 0
        val engine = FakeEngine(inventoryJson())

        val report = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, _ ->
                classifyCalls++
                if (classifyCalls == 1) {
                    // A reorg of the spenders hands both coins back: the
                    // round opens and stages the credited re-delivery, and
                    // stays open past the apply.
                    handler.onChangesetBegin(walletId)
                    for (txid in listOf(plain, linked)) {
                        handler.onWalletChangesetUtxoAdded(
                            walletId, txid, 0, 19_549L, reconcileAddress, reconcileScript, 2_391_743,
                            false, true, false, false,
                        )
                    }
                }
                ByteArray(2) { PlatformWalletPersistenceHandler.OUTPOINT_CLASS_KNOWN_UNCREDITED }
            },
        )
        handler.onChangesetEnd(walletId, success = true)

        for (txid in listOf(plain, linked)) {
            assertFalse(
                "a coin re-credited by the open round stays unspent",
                db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent,
            )
        }
        assertTrue(
            "the mempool spender link is untouched",
            spender.contentEquals(db.txoDao().getByOutpoint(makeOutpoint(linked, 0))!!.spendingTxid),
        )
        assertEquals("both coins are still handed back at the next load", 2, restoredUtxoCount())
        assertFalse("the run stops rather than apply under an open round", report.completed)
        assertEquals(engine.staleRetryLimit + 1, report.staleRetries)
        assertEquals(0, report.flipped)

        // Once the round has closed, the next run classifies both rows
        // again against the engine as it is now.
        val after = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, verdicts ->
                ByteArray(verdicts.size) { PlatformWalletPersistenceHandler.OUTPOINT_CLASS_UNSPENT }
            },
        )
        assertTrue(after.completed)
        assertEquals(0, after.staleRetries)
        assertEquals(2, after.unspent)
        assertEquals(0, after.flipped)
        assertEquals(2, restoredUtxoCount())
    }

    // ── 2. Absence and no-opinion verdicts change nothing ─────────────

    @Test
    fun rowsTheEngineGivesNoVerdictOnAreCountedAndLeftAlone() = runTest {
        // Three store rows the reconcile has no grounds to touch, each
        // counted under its own reason:
        // - absent from BOTH engine inventories (vout 4): residue of a
        //   swept/abandoned transaction, or a funding record this session
        //   never processed (after a restart the engine's finalized set is
        //   empty). Absence proves nothing.
        // - NOT_OWNED (vout 21): the account the store filed the coin under
        //   does not monitor its script, so the engine could never have
        //   credited it there — a store attribution error, not a missing coin.
        // - no resolvable owner (vout 22): a query names the account the
        //   store filed the coin under, because the engine checks that claim
        //   against its own pools. A row whose owner resolves through neither
        //   the explicit link nor the core_addresses projection carries no
        //   claim to check, so it is counted rather than asked about.
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletId,
                address = "yOrphanAddr",
                publicKey = ByteArray(33),
                poolTypeTag = 0,
                addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/7",
                isUsed = true,
                accountId = null,
            ),
        )
        val rows = listOf(Triple(4, 250_000L, "yTestAddr"), Triple(21, 777_000L, "yTestAddr"), Triple(22, 31_000L, "yOrphanAddr"))
        for ((vout, amount, address) in rows) {
            handler.onWalletChangesetUtxoAdded(
                walletId, changeTxid, vout, amount, address, byteArrayOf(0x51), 1_400_000,
                false, true, false, false,
            )
        }
        assertEquals(
            "the orphan row must hang off the address projection for this case to mean anything",
            "yOrphanAddr",
            db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 22))!!.coreAddressId,
        )

        val report = handler.reconcileInventory(inventoryJson(notOwned = listOf(changeTxid to 21)))

        assertTrue(report.completed)
        assertEquals("an unasked row is not handed to the engine", 2, report.storeRows)
        assertEquals("a not-owned or unasked row is not also counted as unknown", 1, report.unknown)
        assertEquals(1, report.notOwned)
        assertEquals(1, report.unresolvedAccount)
        assertEquals(0, report.flipped)
        assertEquals(0, report.mutations)
        for ((vout, amount, _) in rows) {
            val row = db.txoDao().getByOutpoint(makeOutpoint(changeTxid, vout))!!
            assertFalse(row.isSpent)
            assertEquals(amount, row.amount)
        }
    }

    @Test
    fun aRowWhoseAddressArrivedAfterItResolvesItsOwnerTheWayTheRestoreDoes() = runTest {
        // The changeset write links `coreAddressId` only when the address
        // row already exists, and the address-pool callback that inserts it
        // later does not backfill the TXO. The restore loader still routes
        // such a row to its account through the row's own address, so it is
        // handed back to the engine at every launch; the reconcile must
        // resolve it the same way, or a coin the engine proves spent is
        // counted unresolved on every run and restored forever.
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onPersistAccountRegistration(
            walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
        )
        val txid = ByteArray(32) { 0x74 }
        seedUnspentTxo(txid)
        val account = db.accountDao().observeByWallet(walletId).first().single()
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletId,
                address = reconcileAddress,
                poolTypeTag = 0,
                addressIndex = 0,
                derivationPath = "m/44'/1'/0'/0/0",
                accountId = account.id,
            ),
        )
        val stored = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertNull("the address row arrived after the TXO and nothing backfilled it", stored.coreAddressId)
        assertNull(stored.accountId)
        assertEquals("the restore routes the row through its own address", 1, restoredUtxoCount())
        val engine = FakeEngine(inventoryJson(spent = listOf(txid to 0)))

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals("the owner resolves through the row's address", 0, report.unresolvedAccount)
        assertEquals(1, report.storeRows)
        assertEquals(1, report.flipped)
        assertTrue(db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent)
        assertEquals("the flipped coin leaves the restore set", 0, restoredUtxoCount())
        // Asked under the account the restore would have routed it to.
        val query = engine.queries.single()
        assertEquals(account.accountType, query["typeTag"]!!.jsonPrimitive.int)
        assertEquals(account.accountIndex, query["index"]!!.jsonPrimitive.int)
    }

    // ── 3. A consistent store stays untouched ─────────────────────────

    @Test
    fun aConsistentStoreYieldsZeroMutationsAndSpentRowsAreNeverAsked() = runTest {
        // Rows the engine also holds unspent — including a YOUNG coin the
        // engine's verdict calls immature — are consistent, not divergence; a
        // spent row is never even asked about; and the run logs one
        // "mirror consistent" summary line and nothing else.
        seedReconcileWallet()
        val unspent = ByteArray(32) { 0xb1.toByte() }
        val spent = ByteArray(32) { 0xb2.toByte() }
        val young = ByteArray(32) { 0xb3.toByte() }
        seedUnspentTxo(unspent)
        seedUnspentTxo(spent)
        seedUnspentTxo(young, height = reconcileTip - 3)
        markStoredSpent(spent)
        // The engine holds exactly the store's unspent coins, and says so.
        val engine = FakeEngine(
            inventoryJson(
                rows = listOf(
                    engineRowJson(unspent),
                    engineRowJson(young, height = reconcileTip - 3, healVerdict = healImmature),
                ),
            ),
        )
        org.robolectric.shadows.ShadowLog.clear()

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(0, report.mutations)
        assertEquals(1, report.alreadyPresent)
        assertEquals(1, report.skippedImmature)
        assertEquals(2, report.unspent)
        assertEquals(0, report.unknown)
        assertEquals("spent rows are never even asked about", 2, report.storeRows)
        assertEquals(2, engine.classified)
        assertFalse(storedIsSpent(unspent))
        assertFalse(storedIsSpent(young))
        assertTrue("never un-marked", storedIsSpent(spent))
        val summary = org.robolectric.shadows.ShadowLog.getLogs().map { it.msg }
            .single { it.startsWith("txos reconcile:") }
        assertTrue(summary, summary.startsWith("txos reconcile: mirror consistent ("))
        assertTrue(summary, summary.contains("engineRows=2"))
        assertTrue(summary, summary.contains("completed=true"))
    }

    /** `AccountTypeTagFFI::DashpayExternalAccount`: a contact's watch-only
     *  DIP-15 chain. */
    private val ACCOUNT_TYPE_TAG_DASHPAY_EXTERNAL = 13

    /** A watch-only DIP-15 contact (DashPay external) account of [walletId],
     *  owning [address] through the core_addresses projection. */
    private suspend fun seedContactAccount(index: Int, address: String): Long {
        db.walletDao().upsert(WalletEntity(walletId, networkRaw = Network.TESTNET.ffiValue))
        val accountId = db.accountDao().insert(
            org.dashfoundation.dashsdk.persistence.entities.AccountEntity(
                walletId = walletId,
                accountType = ACCOUNT_TYPE_TAG_DASHPAY_EXTERNAL,
                accountIndex = index,
                accountTypeName = "DashpayExternalAccount",
            ),
        )
        db.coreAddressDao().upsert(
            CoreAddressEntity(
                walletId = walletId,
                address = address,
                publicKey = ByteArray(33),
                poolTypeTag = 0,
                addressIndex = 0,
                derivationPath = "m/9'/1'/15'/0'/x/y/$index",
                isUsed = true,
                accountId = accountId,
            ),
        )
        return accountId
    }

    @Test
    fun watchOnlyContactRowsAreAskedAboutAndLeftUnspentHoweverTheyResolve() = runTest {
        // A watch-only DIP-15 contact row is the contact's money: the engine
        // gives it no verdict (`classify_outpoints`), so it is asked about
        // like any other row and never flipped — even when the inventory
        // names a spender for it. Vout 6 is filed under the contact account
        // directly. Vout 8 is the production shape: changeset writes leave
        // txos.accountId null and route ownership through coreAddressId ->
        // core_addresses.accountId, so the query must name the contact
        // account that way too.
        val contactAccountId = seedContactAccount(index = 0, address = "yContactRouted")
        for ((vout, address) in listOf(6 to "yContactAddr", 8 to "yContactRouted")) {
            handler.onWalletChangesetUtxoAdded(
                walletId, changeTxid, vout, 1_230_000L, address, byteArrayOf(0x51), 1_400_000,
                false, true, false, false,
            )
        }
        db.txoDao().upsert(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 6))!!.copy(accountId = contactAccountId))
        assertNull(
            "production shape: accountId is null",
            db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 8))!!.accountId,
        )

        val engine = FakeEngine(inventoryJson(spent = listOf(changeTxid to 6, changeTxid to 8)))
        attributeUnownedTxos(walletId)
        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(2, report.storeRows)
        assertEquals(2, report.unknown)
        assertEquals(0, report.flipped)
        assertEquals(
            "both rows are asked about under the contact account",
            listOf(ACCOUNT_TYPE_TAG_DASHPAY_EXTERNAL, ACCOUNT_TYPE_TAG_DASHPAY_EXTERNAL),
            engine.queries.map { it["typeTag"]!!.jsonPrimitive.int },
        )
        assertFalse(storedIsSpent(changeTxid, 6))
        assertFalse(storedIsSpent(changeTxid, 8))
    }

    // ── 4. Heal pass: a missing engine coin is inserted, validated ────

    @Test
    fun anEngineCoinMissingFromTheStoreIsInsertedWithStubParentAccountAndAddress() = runTest {
        // The inventory carries the engine's own isCoinbase / isConfirmed /
        // isInstantLocked. They are stamped as given, not assumed: a
        // coinbase output filed as an ordinary one misstates maturity in
        // the mirror the engine reloads from.
        seedReconcileWallet()
        val account = db.accountDao().observeByWallet(walletId).first().single()
        val txid = ByteArray(32) { 0x74 }
        val engine = FakeEngine(inventoryJson(rows = listOf(engineRowJson(txid, height = 1_534_921, isCoinbase = true))))

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(1, report.engineRows)
        assertEquals(1, report.inserted)
        assertEquals(19_549L, report.insertedDuffs)
        val coin = db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!
        assertFalse(coin.isSpent)
        assertTrue(coin.isConfirmed)
        assertTrue("a coinbase output must be filed as one", coin.isCoinbase)
        assertEquals(19_549L, coin.amount)
        assertEquals(reconcileAddress, coin.address)
        assertTrue(reconcileScript.contentEquals(coin.scriptPubKey))
        assertEquals(1_534_921, coin.height)
        assertTrue(walletId.contentEquals(coin.walletId))
        assertEquals("filed under the account the engine named", account.id, coin.accountId)
        assertEquals("linked to its address row", reconcileAddress, coin.coreAddressId)
        val parent = db.transactionDao().getByTxid(txid)
        assertNotNull("a stub parent row holds the relationship", parent)
        assertEquals(0, parent!!.transactionData.size)
        assertEquals(1, restoredUtxoCount())
    }

    @Test
    fun theHealPassFollowsTheEnginesVerdictAndRefusesUnresolvedAndUndecodableCoins() = runTest {
        // Confirmations, maturity and well-formedness are the engine's call
        // (its heal verdict); the host only follows it, and adds what needs
        // its store: the account the coin is filed under, and fields it can
        // decode at all.
        seedReconcileWallet() // BIP44 only: no CoinJoin account row
        fun txid(b: Int) = ByteArray(32) { b.toByte() }
        val engine = FakeEngine(
            inventoryJson(
                rows = listOf(
                    engineRowJson(txid(0x76), healVerdict = healImmature),
                    // The host does not second-guess an eligible verdict, even
                    // for a coin it would have called young.
                    engineRowJson(txid(0x77), height = reconcileTip - 3),
                    engineRowJson(txid(0x78), healVerdict = healInvalid),
                    engineRowJson(txid(0x79), typeTag = 1), // CoinJoin: no store account
                    engineRowJson(txid(0x7a), scriptHex = "76a"), // a script that is not hex
                    engineRowJson(txid(0x7b), healVerdict = 9), // a verdict this build does not know
                    engineRowJson(txid(0x7d), txidHex = "7d".repeat(31)), // 31-byte txid
                ),
            ),
        )

        val report = handler.reconcileWith(engine, pageSize = 8)

        assertTrue(report.completed)
        assertEquals(7, report.engineRows)
        assertEquals(1, report.inserted)
        assertEquals(1, report.skippedImmature)
        assertEquals(1, report.skippedUnresolvedAccount)
        assertEquals(4, report.skippedInvalid)
        assertNotNull(db.txoDao().getByOutpoint(makeOutpoint(txid(0x77), 0)))
        for (b in listOf(0x76, 0x78, 0x79, 0x7a, 0x7b)) {
            assertNull("coin $b must not be healed", db.txoDao().getByOutpoint(makeOutpoint(txid(b), 0)))
        }
        assertEquals(1, walletTxos().size)
    }

    @Test
    fun aHealTheDrainWritesSpentIsCountedAsHealedSpent() = runTest {
        // The spender is already a chainlocked row of the store; only the
        // coin it consumed is missing (the funding record never reached the
        // store), so its input claim is still pending. The heal inserts the
        // row and the drain writes it spent on the spot. Nothing was
        // repaired — the engine still holds the coin — but a row was
        // written, so it is a mutation rather than a clean pass.
        seedReconcileWallet()
        val funding = ByteArray(32) { 0x7d }
        val spender = ByteArray(32) { 0x7e }
        db.transactionDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.TransactionEntity(
                txid = spender,
                transactionData = ByteArray(10) { 5 },
                context = 3,
                blockHeight = 2_391_800,
                netAmount = -19_549,
            ),
        )
        db.documentDao().insertPendingInputs(
            listOf(
                PendingInputEntity(
                    outpoint = makeOutpoint(funding, 0),
                    inputIndex = 0,
                    spendingTxid = spender,
                    spendingTransactionTxid = spender,
                    walletId = walletId,
                ),
            ),
        )
        val engine = FakeEngine(inventoryJson(rows = listOf(engineRowJson(funding))))

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(1, report.engineRows)
        assertEquals(1, report.healedSpent)
        assertEquals(0, report.inserted)
        assertEquals(0, report.flipped)
        assertEquals("a row was written, even though nothing was repaired", 1, report.mutations)
        assertTrue(db.txoDao().getByOutpoint(makeOutpoint(funding, 0))!!.isSpent)
        assertEquals("the claim was consumed by the drain", 0, pendingClaims(funding))
        assertEquals(0, restoredUtxoCount())
    }

    @Test
    fun theHealPassNeverHealsContactAccountCoins() = runTest {
        // The engine tracks the watch-only DIP-15 external accounts' coins
        // to show payments TO contacts, but they are the CONTACT's money (12
        // rows / 5,692,493 duffs healed into the store on the 2026-08-25
        // large-wallet validation run before the exclusion). The engine's
        // heal page never offers one (`wallet_utxos_page`): vout 13 is not
        // in it at all. A funds-account coin whose address the store files
        // under a contact account (vout 9) has no address row under its own
        // account, so it is not healed either.
        seedContactAccount(index = 2, address = "yContactPaid")
        val engine = FakeEngine(
            inventoryJson(
                rows = listOf(
                    engineRowJson(changeTxid, vout = 9, amount = 10_000L, address = "yContactPaid", height = 1_400_000),
                    engineRowJson(
                        changeTxid, vout = 13, amount = 10_000L, address = "yContactNoRow", height = 1_400_000,
                        typeTag = ACCOUNT_TYPE_TAG_DASHPAY_EXTERNAL, identities = "11".repeat(32) to "22".repeat(32),
                    ),
                ),
            ),
        )
        attributeUnownedTxos(walletId)
        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals("the contact's coin is never offered", 1, report.engineRows)
        assertEquals(1, report.skippedMissingAddress)
        assertEquals(0, report.inserted)
        assertEquals(0L, report.insertedDuffs)
        for (vout in listOf(9, 13)) {
            assertNull(
                "the contact's coin must not enter the store",
                db.txoDao().getByOutpoint(makeOutpoint(changeTxid, vout)),
            )
        }
    }

    @Test
    fun reconcileStampsResolvedAccountOnHealedRows() = runTest {
        // Persistence lost the TXO. The heal resolves the owning Room
        // account from the inventory's account tuple and stamps it on the
        // inserted row — a healed row with neither accountId nor a
        // resolvable address is skipped by the restore loader at the next
        // mirror-reload.
        db.walletDao().upsert(WalletEntity(walletId, networkRaw = Network.TESTNET.ffiValue))
        // Production shape: onPersistAccountRegistration stores the FFI's
        // 32-zero-byte identity ids verbatim.
        val bip44Id = db.accountDao().insert(
            org.dashfoundation.dashsdk.persistence.entities.AccountEntity(
                walletId = walletId,
                accountType = 0,
                accountIndex = 0,
                accountTypeName = "standardBip44",
                userIdentityId = ByteArray(32),
                friendIdentityId = ByteArray(32),
            ),
        )
        // The address row is saved under the account the tuple resolves to:
        // the heal refuses a coin whose address is not filed under its
        // account, since a cold restore could not sign for it.
        saveReconcileAddress(bip44Id, address = "yOrphanAddr")
        val report = handler.reconcileInventory(
            inventoryJson(rows = listOf(engineRowJson(changeTxid, vout = 11, amount = 70_000L, address = "yOrphanAddr"))),
        )
        assertEquals(1, report.inserted)
        assertEquals(0, report.skippedUnresolvedAccount)
        assertEquals(
            "the healed row must carry the account resolved from the inventory tuple",
            bip44Id, db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 11))!!.accountId,
        )
    }

    @Test
    fun reconcileSkipsHealWhenAddressRowMissing() = runTest {
        // The engine holds a confirmed, deep-enough coin the store lacks,
        // and persistence lost its address row too. A cold restore rebuilds
        // the address pools from saved rows only, so a healed coin would
        // come back into the balance with no derivation path, and selecting
        // it would fail the build. The heal leaves it out and counts it.
        val ownerId = attributeUnownedTxos(walletId)
        val engine = FakeEngine(
            inventoryJson(rows = listOf(engineRowJson(changeTxid, vout = 12, amount = 70_000L))),
        )
        org.robolectric.shadows.ShadowLog.clear()

        val first = handler.reconcileWith(engine)
        assertTrue(first.completed)
        assertEquals(1, first.skippedMissingAddress)
        assertEquals(0, first.inserted)
        assertEquals(0, first.mutations)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 12)))
        val summary = org.robolectric.shadows.ShadowLog.getLogs()
            .single { it.msg.startsWith("txos reconcile: ") && "completed=" in it.msg }
        assertTrue(summary.msg, summary.msg.contains("skippedMissingAddress=1 "))
        assertFalse("counts only, no address", summary.msg.contains(reconcileAddress))

        // Once the address is persisted, a later run heals the coin.
        saveReconcileAddress(ownerId)
        val second = handler.reconcileWith(engine)
        assertTrue(second.completed)
        assertEquals(0, second.skippedMissingAddress)
        assertEquals(1, second.inserted)
        assertNotNull(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 12)))
    }

    @Test
    fun reconcileSkipsHealWhenAddressRowUnderAnotherAccount() = runTest {
        // A cold restore rebuilds each account's address pool from the rows
        // filed under it, so a row with no account, or one under another
        // account than the coin's, leaves the coin as unsignable as no row
        // at all. Only a row under the tuple's account lets the heal in.
        val ownerId = attributeUnownedTxos(walletId)
        val otherId = db.accountDao().insert(
            org.dashfoundation.dashsdk.persistence.entities.AccountEntity(
                walletId = walletId,
                accountType = 0,
                accountIndex = 1,
                accountTypeName = "Standard",
            ),
        )
        val engine = FakeEngine(
            inventoryJson(rows = listOf(engineRowJson(changeTxid, vout = 13, amount = 70_000L))),
        )

        saveCoreAddress(accountId = null, address = reconcileAddress)
        val noAccount = handler.reconcileWith(engine)
        assertTrue(noAccount.completed)
        assertEquals("a row with no account", 1, noAccount.skippedMissingAddress)
        assertEquals(0, noAccount.skippedUnresolvedAccount)
        assertEquals(0, noAccount.inserted)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 13)))

        saveReconcileAddress(otherId)
        val otherAccount = handler.reconcileWith(engine)
        assertTrue(otherAccount.completed)
        assertEquals("a row under another account", 1, otherAccount.skippedMissingAddress)
        assertEquals(0, otherAccount.inserted)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 13)))

        saveReconcileAddress(ownerId)
        val healed = handler.reconcileWith(engine)
        assertTrue(healed.completed)
        assertEquals(0, healed.skippedMissingAddress)
        assertEquals(1, healed.inserted)
        assertEquals(ownerId, db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 13))?.accountId)
    }

    // ── 5. Never un-mark, never delete; idempotent; wallet-scoped ─────

    @Test
    fun reconcileNeverUnmarksSpentRowsEvenWhenEngineDisagrees() = runTest {
        // A row marked spent while the engine lists the coin unspent: a live
        // spend racing the engine is indistinguishable from lost residue,
        // and un-marking mid-payment would let the wallet double-spend.
        handler.onWalletChangesetUtxoAdded(
            walletId, changeTxid, 7, 77_000L, "yTestAddr", byteArrayOf(0x51), 1_400_000,
            false, true, false, false,
        )
        markStoredSpent(changeTxid, 7)

        val report = handler.reconcileInventory(
            inventoryJson(rows = listOf(engineRowJson(changeTxid, vout = 7, amount = 77_000L))),
        )
        assertEquals(1, report.alreadyPresent)
        assertEquals(0, report.storeRows)
        assertEquals(0, report.mutations)
        assertTrue("the row must stay spent — un-marking is never done by reconciliation", storedIsSpent(changeTxid, 7))
    }

    @Test
    fun aSecondRunChangesNothing() = runTest {
        seedReconcileWallet()
        val flippedTxid = ByteArray(32) { 0x81.toByte() }
        val healedTxid = ByteArray(32) { 0x82.toByte() }
        seedUnspentTxo(flippedTxid)
        val engine = FakeEngine(
            inventoryJson(rows = listOf(engineRowJson(healedTxid)), spent = listOf(flippedTxid to 0)),
        )

        assertEquals(2, handler.reconcileWith(engine).mutations)

        val second = handler.reconcileWith(engine)
        assertTrue(second.completed)
        assertEquals(0, second.mutations)
        assertEquals(1, second.alreadyPresent)
        assertEquals("the healed coin is the only unspent row left", 1, second.storeRows)
        assertEquals(1, second.unspent)
        assertEquals(2, walletTxos().size)
    }

    @Test
    fun theReconcileTouchesOnlyTheWalletItWasAskedAbout() = runTest {
        val otherWalletId = ByteArray(32) { 9 }
        seedReconcileWallet()
        seedWalletWithAddress(otherWalletId, "yOtherWalletAddr", xpubFill = 31)
        val mine = ByteArray(32) { 0x91.toByte() }
        val theirs = ByteArray(32) { 0x92.toByte() }
        seedUnspentTxo(mine)
        seedUnspentTxo(theirs, wallet = otherWalletId, address = "yOtherWalletAddr")
        // The fake would flip both if asked; only one may be asked.
        val engine = FakeEngine(inventoryJson(spent = listOf(mine to 0, theirs to 0)))

        val report = handler.reconcileWith(engine)

        assertEquals(1, report.storeRows)
        assertEquals(1, report.flipped)
        assertTrue(db.txoDao().getByOutpoint(makeOutpoint(mine, 0))!!.isSpent)
        assertFalse(
            "the other wallet's coin is untouched",
            db.txoDao().getByOutpoint(makeOutpoint(theirs, 0))!!.isSpent,
        )
        assertEquals(mine.toHex(), engine.queries.single()["txid"]!!.jsonPrimitive.content)
    }

    /**
     * The relaunch shape over a real ON-DISK store [name]: [firstLaunch]
     * runs against a fresh handler whose wallet's BIP44 account owns
     * [address]; the store is then closed, and reopened twice, each time
     * under a fresh handler that [relaunch] checks.
     */
    private suspend fun acrossRelaunches(
        name: String,
        address: String,
        firstLaunch: suspend (PlatformWalletPersistenceHandler, DashDatabase) -> Unit,
        relaunch: suspend (PlatformWalletPersistenceHandler, DashDatabase) -> Unit,
    ) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        suspend fun launch(body: suspend (PlatformWalletPersistenceHandler, DashDatabase) -> Unit) {
            val store = Room.databaseBuilder(context, DashDatabase::class.java, name)
                .allowMainThreadQueries()
                .build()
            try {
                val handler = PlatformWalletPersistenceHandler(
                    store, Dispatchers.Unconfined,
                    storedTransactionInputs = storedInputs, storeRules = GoldenStoreRules,
                )
                body(handler, store)
            } finally {
                store.close()
            }
        }
        context.deleteDatabase(name)
        try {
            launch { h, store ->
                h.onPersistWalletMetadata(walletId, testnet, groupId, 0)
                h.onPersistAccountRegistration(
                    walletId, 0, 0, 0, 0, 0, ByteArray(0), ByteArray(0), ByteArray(78) { 30 },
                )
                val account = store.accountDao().observeByWallet(walletId).first().single()
                store.coreAddressDao().upsert(
                    CoreAddressEntity(
                        walletId = walletId,
                        address = address,
                        poolTypeTag = 0,
                        addressIndex = 0,
                        derivationPath = "m/44'/1'/0'/0/0",
                        accountId = account.id,
                    ),
                )
                firstLaunch(h, store)
            }
            repeat(2) { launch(relaunch) }
        } finally {
            context.deleteDatabase(name)
        }
    }

    @Test
    fun repeatedRelaunchesRestoreNothingForAFlippedCoin() = runTest {
        // The acceptance shape: after the run that flipped the phantom, a
        // relaunch — a fresh handler over the same ON-DISK store — restores
        // nothing for it, and so does the relaunch after that.
        val txid = ByteArray(32) { 0xa1.toByte() }
        acrossRelaunches(
            "txo-reconcile-restart.db",
            reconcileAddress,
            firstLaunch = { h, _ ->
                h.onWalletChangesetUtxoAdded(
                    walletId, txid, 0, 19_549, reconcileAddress, reconcileScript, 2_391_743,
                    false, true, false, false,
                )
                assertEquals("the phantom the engine would be handed", 1, restoredUtxoCount(h))
                val report = h.reconcileWith(FakeEngine(inventoryJson(spent = listOf(txid to 0))))
                assertEquals(1, report.flipped)
                assertEquals(0, restoredUtxoCount(h))
            },
            relaunch = { h, store ->
                assertTrue(store.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent)
                assertEquals("a relaunch without a rescan restores nothing", 0, restoredUtxoCount(h))
            },
        )
    }

    // ── 6. Run shape: paging, failures, cancellation ──────────────────

    @Test
    fun theClassifyPassWalksEveryUnspentRowAcrossFlips() = runTest {
        // Flipped rows leave the `isSpent = 0` predicate; the outpoint
        // cursor sits past them, so the next page still starts at the first
        // row this walk has not seen.
        seedReconcileWallet()
        val txids = (0 until 5).map { i -> ByteArray(32) { (0xf0 + i).toByte() } }
        txids.forEach { seedUnspentTxo(it) }
        val engine = FakeEngine(inventoryJson(spent = txids.map { it to 0 }))

        val report = handler.reconcileWith(engine, pageSize = 2)

        assertTrue(report.completed)
        assertEquals(5, report.storeRows)
        assertEquals("flipping rows out of the page does not skip the next ones", 5, report.flipped)
        assertEquals(3, engine.batches)
        assertEquals(0, restoredUtxoCount())
    }

    /** An engine of five confirmed coins on [changeTxid] from [firstVout]. */
    private fun fiveCoinEngine(firstVout: Int) = FakeEngine(
        inventoryJson(rows = (0 until 5).map { engineRowJson(changeTxid, vout = firstVout + it, amount = 1_000L) }),
    )

    @Test
    fun aRunStopsWhereTheEnginesBudgetSaysAndTheNextRunsStartWhereItSays() = runTest {
        // How much one run reads and where the next starts are the engine's
        // decisions: every read is one page of its budget, each applied
        // report answers whether budget is left, and begin says where a run
        // starts. The host stops when told and starts where told; it keeps
        // no place of its own. 5 coins at 2 per page: 3 heal pages, then 3
        // store pages.
        saveReconcileAddress(attributeUnownedTxos(walletId))
        val engine = fiveCoinEngine(firstVout = 60).apply { budget = 2 }

        // Run 1: two heal pages; the second's report leaves no budget.
        val first = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(first.stoppedOnBudget)
        assertFalse("a budget stop has not reached the end of the cycle", first.completed)
        assertFalse(first.resumedFromCheckpoint)
        assertEquals(0, first.transportFailures + first.storeFailures)
        assertEquals(listOf(0, 2), engine.healStarts)
        assertEquals(4, first.engineRows)
        assertEquals("both applied pages landed", 4, first.inserted)
        assertEquals("the classify pass waits for the heal pass", 0, engine.batches)

        // Run 2: the engine resumes the heal pass after the last applied
        // page; it reaches its end, and the classify pass starts at the
        // store's first row.
        val second = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(second.resumedFromCheckpoint)
        assertTrue(second.stoppedOnBudget)
        assertFalse(second.completed)
        assertEquals("only the page run 1 did not apply", listOf(0, 2, 4), engine.healStarts)
        assertEquals(1, second.engineRows)
        assertEquals(1, second.inserted)
        assertEquals(2, second.storeRows)
        assertEquals(1, engine.batches)
        assertEquals(listOf(60, 61), engine.queries.map { it["vout"]!!.jsonPrimitive.int })
        assertEquals(
            "the page was reported with its last outpoint as the store cursor",
            "classify applied ${makeOutpoint(changeTxid, 61).toHex()}",
            engine.events.last(),
        )

        // Run 3: the engine hands that cursor back; the classify pass
        // resumes after it and reaches the store's last page. Every row is
        // classified once across the runs.
        val third = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(third.resumedFromCheckpoint)
        assertFalse(third.stoppedOnBudget)
        assertTrue(third.completed)
        assertEquals("the heal pass is not read again in this cycle", 3, engine.pages)
        assertEquals(3, third.storeRows)
        assertEquals(3, third.unspent)
        assertEquals((60 until 65).toList(), engine.queries.map { it["vout"]!!.jsonPrimitive.int })
        assertEquals("the store's last page ends the cycle", "classify applied null", engine.events.last())

        // Run 4: a new cycle, at the first heal page, walks everything.
        engine.budget = 16
        val fourth = handler.reconcileWith(engine, pageSize = 2)
        assertFalse(fourth.resumedFromCheckpoint)
        assertTrue(fourth.completed)
        assertEquals(0, engine.healStarts[3])
        assertEquals(5, fourth.engineRows)
        assertEquals(5, fourth.alreadyPresent)
        assertEquals(5, fourth.storeRows)
        assertEquals(0, fourth.mutations)
    }

    @Test
    fun aBudgetStopWithNothingFoundLogsAsInformationNotAWarning() = runTest {
        saveReconcileAddress(attributeUnownedTxos(walletId))
        val engine = fiveCoinEngine(firstVout = 90)
        assertEquals(5, handler.reconcileWith(engine, pageSize = 8).inserted)
        org.robolectric.shadows.ShadowLog.clear()

        engine.budget = 1
        val report = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(report.stoppedOnBudget)
        assertEquals(0, report.mutations)
        val summary = org.robolectric.shadows.ShadowLog.getLogs()
            .single { it.msg.startsWith("txos reconcile: ") && "completed=" in it.msg }
        assertEquals(android.util.Log.INFO, summary.type)
        assertTrue(summary.msg, summary.msg.startsWith("txos reconcile: page budget used, resuming next run ("))
        assertTrue(summary.msg, summary.msg.contains("stoppedOnBudget=true resumedFromCheckpoint=false"))
    }

    @Test
    fun aStalePageThatOutlastsTheBudgetStopsOnTheBudget() = runTest {
        // A stale page is read again, and every read is a page of the
        // budget: a read past it comes back budget-spent with nothing held,
        // and the run stops there, counting none of the page as walked.
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x86.toByte() }
        seedUnspentTxo(txid)
        val engine = FakeEngine(inventoryJson()).apply {
            budget = 3
            staleRetryLimit = 10
        }

        val report = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, verdicts ->
                commitARound()
                verdicts
            },
        )

        assertTrue(report.stoppedOnBudget)
        assertFalse(report.completed)
        assertEquals(2, report.staleRetries)
        assertEquals("the unclassified page is not counted as walked", 0, report.storeRows)
        assertEquals(
            listOf(
                "heal", "release", "heal applied",
                "classify", "release", "classify", "release", "budget spent",
            ),
            engine.events,
        )
    }

    @Test
    fun aStorePageWithNothingToAskIsStillClassifiedAndReported() = runTest {
        // Each classification is one page of the run's budget and names the
        // page the applied report moves the engine past, so a store page
        // with nothing to ask — here the empty store — is classified too.
        seedReconcileWallet()
        val engine = FakeEngine(inventoryJson())

        val report = handler.reconcileWith(engine)

        assertTrue(report.completed)
        assertEquals(0, report.storeRows)
        assertEquals(
            listOf("heal", "release", "heal applied", "classify []", "release", "classify applied null"),
            engine.events,
        )
    }

    @Test
    fun aFailedHealPageIsNotReportedSoTheNextRunReadsItAgain() = runTest {
        // The next run must read the page that failed, not the one after it,
        // and the classify pass must not start until the heal pass ends.
        saveReconcileAddress(attributeUnownedTxos(walletId))
        val engine = fiveCoinEngine(firstVout = 70)
        val failed = handler.reconcileWith(
            engine,
            healPage = { served -> if (engine.pages == 1) served else null },
        )
        assertFalse(failed.completed)
        assertFalse("a failure is not a budget stop", failed.stoppedOnBudget)
        assertEquals(1, failed.transportFailures)
        assertEquals(2, failed.inserted)
        assertEquals(0, engine.batches)
        assertEquals(1, engine.events.count { it == "heal applied" })

        val next = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(next.resumedFromCheckpoint)
        assertTrue(next.completed)
        assertEquals("resumed at the failed page, after the applied one", listOf(0, 2, 2, 4), engine.healStarts)
        assertEquals(3, next.inserted)
        assertEquals("the classify pass covered every row once", 5, next.storeRows)
        for (vout in 70 until 75) {
            assertNotNull(db.txoDao().getByOutpoint(makeOutpoint(changeTxid, vout)))
        }
    }

    @Test
    fun aHealPageThatDoesNotDecodeIsReleasedAndReadAgainByTheNextRun() = runTest {
        // The strict page decode throws; the page's guard is released on the
        // way out, and the page is not reported, so the engine serves it
        // again.
        saveReconcileAddress(attributeUnownedTxos(walletId))
        val engine = fiveCoinEngine(firstVout = 100).apply { budget = 1 }
        assertTrue(handler.reconcileWith(engine, pageSize = 2).stoppedOnBudget)
        engine.budget = 16

        for (
            malformed in listOf(
                """{"utxos":[],"hasMore":false}""",
                """{"utxos":[],"hasMore":true,"budgetSpent":true}""",
            )
        ) {
            val reads = engine.pages
            val thrown = runCatching { handler.reconcileWith(engine, healPage = { malformed }) }.exceptionOrNull()
            assertTrue("$malformed must fail the decode, got $thrown", thrown is IllegalArgumentException)
            assertEquals("the resumed run read the page after the applied one", 2, engine.healStarts.last())
            assertEquals(reads + 1, engine.pages)
            assertEquals(listOf("heal", "release"), engine.events.takeLast(2))
        }

        val next = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(next.resumedFromCheckpoint)
        assertTrue(next.completed)
        assertEquals(listOf(0, 2, 2, 2, 4), engine.healStarts)
        assertEquals(3, next.inserted)
        assertEquals("the classify pass started only once the heal pass ended", 5, next.storeRows)
    }

    @Test
    fun aFailedOrStaleClassifyPageIsNotReportedSoTheNextRunReadsItAgain() = runTest {
        seedReconcileWallet()
        val txids = (0 until 6).map { i -> ByteArray(32) { (0xa0 + i).toByte() } }
        txids.forEach { seedUnspentTxo(it) }
        val engine = FakeEngine(inventoryJson())
        fun firstBytes() = engine.queries.map { it["txid"]!!.jsonPrimitive.content.substring(0, 2) }

        // The second classification batch fails.
        var batch = 0
        val failed = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, verdicts -> if (++batch == 2) null else verdicts },
        )
        assertFalse(failed.completed)
        assertEquals(1, failed.transportFailures)
        assertEquals(listOf("a0", "a1", "a2", "a3"), firstBytes())

        // The second page stays stale past the engine's retry limit: a round
        // commits between every read and its apply.
        val stale = handler.reconcileWith(
            engine,
            classifyOutpoints = { _, verdicts ->
                commitARound()
                verdicts
            },
        )
        assertTrue(stale.resumedFromCheckpoint)
        assertFalse(stale.completed)
        assertFalse(stale.stoppedOnBudget)
        assertEquals(engine.staleRetryLimit + 1, stale.staleRetries)
        assertEquals("the heal pass already ended in this cycle", 1, engine.pages)

        // A clean run picks up at the page that never applied.
        val next = handler.reconcileWith(engine, pageSize = 2)
        assertTrue(next.resumedFromCheckpoint)
        assertTrue(next.completed)
        assertEquals(4, next.storeRows)
        val staleReads = List(engine.staleRetryLimit + 1) { listOf("a2", "a3") }.flatten()
        assertEquals(
            "a0, a1 then the failed a2, a3; the stale page's a2, a3 each try; then a2 to a5",
            listOf("a0", "a1", "a2", "a3") + staleReads + listOf("a2", "a3", "a4", "a5"),
            firstBytes(),
        )
    }

    @Test
    fun aClassifyStartWithACursorThisStoreDidNotWriteStartsAtTheFirstRow() = runTest {
        // The store cursor is this side's own 36-byte outpoint, handed back
        // as it was given. Anything else starts the walk at the first row
        // rather than at an arbitrary BLOB position; the passes are
        // idempotent, so that costs only the walk.
        seedReconcileWallet()
        val txids = (0 until 3).map { i -> ByteArray(32) { (0xc0 + i).toByte() } }
        txids.forEach { seedUnspentTxo(it) }
        val engine = FakeEngine(inventoryJson())

        val report = handler.reconcileTxos(
            walletId = walletId,
            start = PlatformWalletPersistenceHandler.TxoReconcileStart.Classify(ByteArray(8) { 0xff.toByte() }),
            engine = engine.also { it.begin() },
            pageSize = 8,
        )

        assertTrue(report.completed)
        assertTrue(report.resumedFromCheckpoint)
        assertEquals(3, report.storeRows)
        assertEquals("no heal page is read for a classify start", 0, engine.pages)
    }

    @Test
    fun aCancelledPageIsNeverReportedApplied() = runTest {
        // A run that a wallet deletion or a close cancelled stops between
        // pages; the page it read is not written and not reported, so the
        // engine does not move past it.
        saveReconcileAddress(attributeUnownedTxos(walletId))
        val engine = fiveCoinEngine(firstVout = 120)
        var cancelled = false
        val report = handler.reconcileWith(
            engine,
            isCancelled = { cancelled },
            healPage = { served -> served.also { cancelled = true } },
        )
        assertFalse(report.completed)
        assertEquals("the cancelled step wrote nothing", 0, report.inserted)
        assertEquals(listOf("heal", "release"), engine.events)

        val next = handler.reconcileWith(engine, pageSize = 2)
        assertFalse(next.resumedFromCheckpoint)
        assertEquals(listOf(0, 0, 2, 4), engine.healStarts)
        assertEquals(5, next.inserted)
    }

    @Test
    fun aCancelledCallerStillReleasesTheHeldPage() = runTest {
        // The caller's coroutine is cancelled while a classification it
        // holds a guard for is in flight: the guard is released on the way
        // out all the same, and the page is not reported.
        seedReconcileWallet()
        seedUnspentTxo(ByteArray(32) { 0x87.toByte() })
        val engine = FakeEngine(inventoryJson())
        val parked = kotlinx.coroutines.CompletableDeferred<Unit>()
        val run = launch {
            handler.reconcileWith(
                engine,
                classifyOutpoints = { _, _ ->
                    parked.complete(Unit)
                    kotlinx.coroutines.awaitCancellation()
                },
            )
        }
        parked.await()
        assertTrue("sanity: the classification holds its guard", engine.held)

        run.cancel()
        run.join()

        assertFalse("released despite the cancellation", engine.held)
        assertEquals(listOf("classify", "release"), engine.events.takeLast(2))
        assertFalse(engine.events.any { it.startsWith("classify applied") })
    }

    @Test
    fun reconcileStopsWhenAClassificationBatchFails() = runTest {
        // No verdicts, no classification: the classify pass stops rather
        // than guessing at rows it could not ask the engine about.
        seedReconcileWallet()
        for (vout in 50 until 53) seedUnspentTxo(changeTxid, vout)
        val engine = FakeEngine(inventoryJson())
        val report = handler.reconcileWith(engine, pageSize = 1, classifyOutpoints = { _, _ -> null })

        assertFalse(report.completed)
        assertEquals(1, report.transportFailures)
        assertFalse("a failed batch is never reported", engine.events.any { it.startsWith("classify applied") })
        assertEquals(0, report.unknown)
        assertEquals(0, report.flipped)
    }

    @Test
    fun theRunStopsWhenTheHealCannotReadTheStore() = runTest {
        // The heal asks the store, once per page, which engine coins it
        // already holds. A read that fails there must not read as "absent"
        // (that would insert a row the store may well hold): the step fails,
        // it rolls back, and the run stops.
        val faults = useFaultedDatabase("SELECT outpoint FROM txos WHERE outpoint IN")
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x84.toByte() }
        faults.armed = true
        val engine = FakeEngine(inventoryJson(rows = listOf(engineRowJson(txid))))
        val report = handler.reconcileWith(engine)
        faults.armed = false

        assertFalse(report.completed)
        assertEquals(1, report.storeFailures)
        assertEquals(
            "the guard is released and the failed page never reported",
            listOf("heal", "release"),
            engine.events,
        )
        assertEquals("a failed read is not a hit either", 0, report.alreadyPresent)
        assertEquals(0, report.inserted)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(txid, 0)))
    }

    @Test
    fun theRunStopsWhenTheFlipCannotWrite() = runTest {
        // The classify pass marks each known-uncredited row spent. A write
        // that fails there must not read as "stale": the step fails, nothing
        // staged is kept, and the row stays as it was.
        val faults = useFaultedDatabase("UPDATE txos SET isSpent = 1")
        seedReconcileWallet()
        val txid = ByteArray(32) { 0x85.toByte() }
        seedUnspentTxo(txid)
        org.robolectric.shadows.ShadowLog.clear()
        faults.armed = true
        val report = handler.reconcileWith(FakeEngine(inventoryJson(spent = listOf(txid to 0))))
        faults.armed = false

        assertFalse(report.completed)
        assertEquals(1, report.storeFailures)
        assertEquals("the page itself was read", 1, report.storeRows)
        assertEquals(0, report.flipped)
        assertEquals("a failed write is not a stale page either", 0, report.staleRetries)
        assertFalse(db.txoDao().getByOutpoint(makeOutpoint(txid, 0))!!.isSpent)
        val failure = org.robolectric.shadows.ShadowLog.getLogs()
            .map { it.msg }
            .single { it.startsWith("txos reconcile: store step failed") }
        assertTrue(failure, failure.contains("operation=flip"))
        assertFalse(failure, failure.contains(txid.toHex()))
    }

    @Test
    fun aCancelledRunDoesNothingAndSaysSo() = runTest {
        seedReconcileWallet()
        val engine = FakeEngine(inventoryJson(rows = listOf(engineRowJson(ByteArray(32) { 0x11 }))))

        val report = handler.reconcileWith(engine, isCancelled = { true })

        assertFalse(report.completed)
        assertEquals(0, report.mutations)
        assertEquals("cancellation is checked before the first engine read", 0, engine.pages)
        assertEquals(0, walletTxos().size)
    }

    @Test
    fun aRunCancelledMidWayStopsAtThePageBoundaryAndKeepsWhatLanded() = runTest {
        seedReconcileWallet()
        val engine = FakeEngine(
            inventoryJson(rows = (0 until 6).map { i -> engineRowJson(ByteArray(32) { (0x20 + i).toByte() }) }),
        )
        var checks = 0

        val report = handler.reconcileWith(
            engine,
            // The run checks before each engine read, before each store step
            // and before each applied report: the first three admit page
            // one, its heal and its report; the fourth (before page two)
            // reports the epoch bumped.
            isCancelled = { ++checks >= 4 },
        )

        assertFalse(report.completed)
        assertEquals(1, engine.pages)
        assertEquals(listOf("heal", "release", "heal applied"), engine.events)
        assertEquals("the page that landed stays", 2, report.inserted)
        assertEquals(2, walletTxos().size)
    }

    @Test
    fun aPageReadWhileTheManagerShutsDownNeverReachesTheStore() = runTest {
        // Shutdown (or a wallet deletion) bumps the epoch while an engine
        // read is parked; the page that read returns must not be written:
        // cancellation is re-checked under the exclusion lock, after the
        // read and before the write.
        seedReconcileWallet()
        val engine = FakeEngine(
            inventoryJson(rows = listOf(engineRowJson(ByteArray(32) { 0x41 }), engineRowJson(ByteArray(32) { 0x42 }))),
        )
        var cancelled = false

        val report = handler.reconcileWith(
            engine,
            pageSize = 1,
            isCancelled = { cancelled },
            healPage = { served -> served.also { cancelled = true } },
        )

        assertFalse(report.completed)
        assertEquals("no second engine read may start", 1, engine.pages)
        assertEquals("the old page must not reach the store", 0, report.mutations)
        assertEquals("released, and not reported applied", listOf("heal", "release"), engine.events)
        assertEquals(0, walletTxos().size)
    }

    // ── 7. Logs carry counts and digests only ─────────────────────────

    @Test
    fun theReconcileLogsCarryNoWalletHistory() = runTest {
        // Every line the reconcile writes, rendered with fixture values
        // shaped like the real thing: no address, no txid or outpoint in
        // either byte orientation, no script, no wallet id — and, as a
        // backstop against any future field, no long hex or address-length
        // Base58 run at all. References are 12 hex characters, keyed: the
        // plain SHA-256 prefix of a public outpoint (what anyone holding the
        // logs could compute and match) never appears.
        val address = "yTestPrivacyFixtureAddress12345678"
        val healedTxid = ByteArray(32) { (0xa0 + it % 16).toByte() }
        val flippedTxid = ByteArray(32) { (0x30 + it % 16).toByte() }
        val unknownTxid = ByteArray(32) { (0x50 + it % 16).toByte() }
        seedWalletWithAddress(walletId, address)
        seedUnspentTxo(flippedTxid, vout = 1, address = address)
        seedUnspentTxo(unknownTxid, vout = 2, address = address)
        val engine = FakeEngine(
            inventoryJson(
                rows = listOf(
                    engineRowJson(healedTxid, amount = 100_001L, address = address, height = 1_434_986),
                    // Refused (immature), so the skip path renders too.
                    engineRowJson(ByteArray(32) { 0x66 }, address = address, height = reconcileTip, healVerdict = healImmature),
                ),
                spent = listOf(flippedTxid to 1),
            ),
        )
        org.robolectric.shadows.ShadowLog.clear()

        val report = handler.reconcileWith(engine)
        // A second, failing run renders the incomplete summary as well.
        handler.reconcileWith(engine, classifyOutpoints = { _, _ -> null })

        assertEquals(1, report.inserted)
        assertEquals(1, report.flipped)
        assertEquals(1, report.unknown)
        // The report still carries the totals for the host; only the log
        // must not.
        assertEquals(100_001L, report.insertedDuffs)
        assertEquals(19_549L, report.flippedDuffs)
        val lines = org.robolectric.shadows.ShadowLog.getLogs().map { it.msg }
            .filter { it.contains("txos reconcile") }
        assertTrue(lines.any { it.startsWith("txos reconcile: item action=healed ") })
        assertTrue(lines.any { it.startsWith("txos reconcile: item action=flipped_spent ") })
        assertTrue(lines.any { it.startsWith("txos reconcile: inserted=") || it.startsWith("txos reconcile: engineRows=") })
        assertTrue(lines.any { it.contains("transportFailures=1") && it.contains("completed=false") })
        val walletRef = logReference(walletId)
        assertTrue("every summary names the wallet by reference", lines.filter { "completed=" in it }.all { "wallet=$walletRef" in it })
        val flippedRef = logReference(makeOutpoint(flippedTxid, 1))
        assertTrue(
            "the flipped coin's line carries its in-process reference",
            lines.any { it == "txos reconcile: item action=flipped_spent outpoint=$flippedRef wallet=$walletRef" },
        )

        val forbidden = listOf(
            "address" to address,
            "script" to reconcileScript.toHex(),
            "healed txid" to healedTxid.toHex(),
            "healed txid reversed" to healedTxid.reversedArray().toHex(),
            "flipped txid" to flippedTxid.toHex(),
            "flipped txid reversed" to flippedTxid.reversedArray().toHex(),
            "unknown txid" to unknownTxid.toHex(),
            "flipped outpoint" to makeOutpoint(flippedTxid, 1).toHex(),
            "wallet id" to walletId.toHex(),
            "healed outpoint's unkeyed digest" to unkeyedReference(makeOutpoint(healedTxid, 0)),
            "flipped outpoint's unkeyed digest" to unkeyedReference(makeOutpoint(flippedTxid, 1)),
            "wallet id's unkeyed digest" to unkeyedReference(walletId),
            // As a logged value: a bare digit run could occur in a digest.
            "healed amount" to "=100001",
            "flipped amount" to "=19549",
            "amount total" to "Duffs",
        )
        val longHex = Regex("[0-9a-fA-F]{32,}")
        val base58Run = Regex("[1-9A-HJ-NP-Za-km-z]{26,}")
        for (line in lines) {
            for ((label, value) in forbidden) {
                assertFalse("the log must not carry the $label: $line", line.contains(value, ignoreCase = true))
            }
            assertNull("no 32+ character hex run: $line", longHex.find(line))
            assertNull("no address-length Base58 run: $line", base58Run.find(line))
        }
    }

    /** The reference an UNKEYED digest would give [value] — what anyone
     *  holding the logs could compute for a public outpoint. */
    private fun unkeyedReference(value: ByteArray): String =
        java.security.MessageDigest.getInstance("SHA-256").digest(value).copyOf(6).toHex()

    @Test
    fun logReferencesAreKeyedPerProcessAndStableWithinIt() {
        // Stable within the process, so one run's lines still correlate;
        // never the plain SHA-256 prefix, so a public outpoint cannot be
        // hashed and matched against the logs.
        val outpoint = makeOutpoint(ByteArray(32) { (0x40 + it).toByte() }, 3)
        val ref = logReference(outpoint)
        assertTrue("12 lower-hex characters: $ref", Regex("[0-9a-f]{12}").matches(ref))
        assertEquals(ref, logReference(outpoint.copyOf()))
        assertFalse("distinct values get distinct references", ref == logReference(makeOutpoint(ByteArray(32), 3)))
        for (value in listOf(outpoint, walletId, ByteArray(0))) {
            assertFalse(
                "a reference must not be the unkeyed digest",
                logReference(value) == unkeyedReference(value),
            )
        }
    }

    @Test
    fun reconcileRejectsAMalformedInventoryRowInsteadOfHealingIt() = runTest {
        // The transport is a typed contract on both ends. A row missing its
        // amount (or carrying a key this reader does not know) must fail the
        // decode loudly — the alternative is a defaulted row written into
        // the mirror the engine reloads from.
        val malformed = """{"utxos":[{"typeTag":0,"txid":"${changeTxid.toHex()}",""" +
            """"vout":40,"address":"yStxXHHzhAx58JhaPBNhn3xsH93UwBM2nd","height":1400000}],""" +
            """"hasMore":false,"budgetSpent":false}"""
        val engine = FakeEngine(inventoryJson())
        val thrown = runCatching { handler.reconcileWith(engine, healPage = { malformed }) }.exceptionOrNull()
        assertTrue(
            "strict decode must throw, got $thrown",
            thrown is kotlinx.serialization.SerializationException,
        )
        assertEquals(
            "the page's guard is released on the way out, and the page is not reported",
            listOf("heal", "release"),
            engine.events,
        )
        assertNull(
            "nothing was healed from the malformed page",
            db.txoDao().getByOutpoint(makeOutpoint(changeTxid, 40)),
        )
    }

    @Test
    fun anInventoryRowMissingAnyRequiredFieldFailsTheDecode() {
        // The account tuple is the routing context a healed row is filed
        // under. A row missing `index` must not decode as account 0 and be
        // healed under the wrong owner; the address, script and flags are
        // written into a healed row as given, so a missing one must not
        // decode as empty or false. Only the DashPay identity halves may be
        // absent.
        val complete = kotlinx.serialization.json.Json.parseToJsonElement(
            engineRowJson(changeTxid, vout = 41),
        ).jsonObject
        fun page(row: Map<String, kotlinx.serialization.json.JsonElement>) =
            """{"utxos":[${kotlinx.serialization.json.JsonObject(row)}],"hasMore":false,"budgetSpent":false}"""
        assertEquals(
            1,
            PlatformWalletPersistenceHandler.decodeEngineUtxoPage(page(complete)).utxos.size,
        )

        for (
            key in listOf(
                "typeTag", "standardTag", "index", "registrationIndex", "keyClass", "txid", "vout", "amount",
                "address", "scriptHex", "height", "isConfirmed", "isInstantlocked", "isCoinbase", "isLocked",
                "healVerdict",
            )
        ) {
            val thrown = runCatching {
                PlatformWalletPersistenceHandler.decodeEngineUtxoPage(page(complete - key))
            }.exceptionOrNull()
            assertTrue(
                "a row without `$key` must fail the decode, got $thrown",
                thrown is kotlinx.serialization.SerializationException,
            )
        }
    }

    @Test
    fun anInventoryPageMissingAKeyOrClaimingAReadPastItsBudgetFailsTheDecode() {
        // A page that lost a key must not read as the last page (the heal
        // walk would end early and leave later engine coins unrepaired) or
        // as no budget stop; a budget-spent page that carries a read is one
        // the native side says it did not make; and the page carries no
        // cursor any more — the engine keeps the run's place.
        val row = engineRowJson(changeTxid, vout = 42)
        fun decodes(page: String) =
            runCatching { PlatformWalletPersistenceHandler.decodeEngineUtxoPage(page) }
        assertTrue(decodes("""{"utxos":[$row],"hasMore":false,"budgetSpent":false}""").isSuccess)
        assertTrue(decodes("""{"utxos":[$row],"hasMore":true,"budgetSpent":false}""").isSuccess)
        assertTrue(decodes("""{"utxos":[],"hasMore":false,"budgetSpent":true}""").isSuccess)
        for (
            (label, page) in listOf(
                "no utxos" to """{"hasMore":false,"budgetSpent":false}""",
                "no hasMore" to """{"utxos":[$row],"budgetSpent":false}""",
                "no budgetSpent" to """{"utxos":[$row],"hasMore":false}""",
                "a budget stop with rows" to """{"utxos":[$row],"hasMore":false,"budgetSpent":true}""",
                "a budget stop with more to come" to """{"utxos":[],"hasMore":true,"budgetSpent":true}""",
                "a cursor" to """{"utxos":[],"cursor":null,"hasMore":false,"budgetSpent":false}""",
            )
        ) {
            val thrown = decodes(page).exceptionOrNull()
            assertTrue("$label must fail the decode, got $thrown", thrown is IllegalArgumentException)
        }
    }

    // ── Cross-language golden fixture (shared with rs-unified-sdk-jni) ──

    /**
     * The checked-in TXO-reconcile transport payloads. The Rust
     * `wallet_manager::tests` read the SAME file (`include_str!` of this
     * resource): they serialize the real `UtxoPage` for four heal-page
     * rows and require `inventoryPage` exactly, and they deserialize
     * `outpointQueries` through the real `OutpointQuery` conversion. Here
     * the page is decoded by the production decoder and the queries are
     * built by the production encoder, so neither codec can drift from the
     * other without one of the two suites failing.
     */
    private fun reconcileGolden(): kotlinx.serialization.json.JsonObject =
        javaClass.getResourceAsStream("/golden/txo_reconcile_transport_v1.json")
            .use { requireNotNull(it) { "golden fixture resource missing" }.readBytes() }
            .let { kotlinx.serialization.json.Json.parseToJsonElement(it.decodeToString()).jsonObject }

    /** The four golden coins: txid bytes counting up from [first]. */
    private fun goldenTxid(first: Int) = ByteArray(32) { (first + it).toByte() }
    private fun goldenScript(fill: Int) =
        byteArrayOf(0x76, 0xa9.toByte(), 0x14) + ByteArray(20) { fill.toByte() } +
            byteArrayOf(0x88.toByte(), 0xac.toByte())
    private val goldenUserIdentity = ByteArray(32) { 0xa1.toByte() }
    private val goldenFriendIdentity = ByteArray(32) { 0xb2.toByte() }

    @Test
    fun theInventoryDecoderReadsTheGoldenRustPage() {
        val page = PlatformWalletPersistenceHandler.decodeEngineUtxoPage(
            reconcileGolden()["inventoryPage"]!!.toString(),
        )

        assertTrue(page.hasMore)
        assertFalse(page.budgetSpent)
        assertEquals(
            listOf(
                // BIP44 account 0: every account field zero, and present.
                PlatformWalletPersistenceHandler.EngineUtxoRow(
                    0, 0, 0, 0, 0, null, null, goldenTxid(0x00).toHex(), 0, 19_549L,
                    reconcileAddress, goldenScript(0x5b).toHex(), 1_534_921,
                    true, false, false, false, healEligible,
                ),
                // Non-default account fields, every flag set, and an amount
                // past 32 bits.
                PlatformWalletPersistenceHandler.EngineUtxoRow(
                    0, 1, 2, 0, 0, null, null, goldenTxid(0x20).toHex(), 7, 5_000_000_000L,
                    "yGoldenFixtureBip32Addr", goldenScript(0xc3).toHex(), 1_400_000,
                    true, true, true, true, healEligible,
                ),
                // A registration index, and a script with no address form.
                PlatformWalletPersistenceHandler.EngineUtxoRow(
                    3, 0, 0, 4, 0, null, null, goldenTxid(0x40).toHex(), 1, 100_000L,
                    "", "", 0,
                    false, false, false, false, healInvalid,
                ),
                // DashPay: both identity halves, as lower hex.
                PlatformWalletPersistenceHandler.EngineUtxoRow(
                    12, 0, 1, 0, 0, goldenUserIdentity.toHex(), goldenFriendIdentity.toHex(),
                    goldenTxid(0x60).toHex(), 3, 250_000L,
                    "yGoldenFixtureDashPayAddr", goldenScript(0xd4).toHex(), 1_534_000,
                    true, true, false, false, healImmature,
                ),
            ),
            page.utxos,
        )
    }

    @Test
    fun classificationQueriesMatchTheGoldenRustInput() {
        // The same four coins, filed under the store accounts they resolve
        // to, through the encoder [readUnspentPage] uses. A zeroed identity
        // half on a non-DashPay account goes out absent, as the native side
        // emits it. Coin 0 is the common BIP44 account-0 case, every tuple
        // field 0 and still present: kotlinx's default `Json` drops a
        // property equal to its default, and the native side rejected every
        // such batch ("missing field `standardTag`", int26/int27 devices).
        fun account(type: Int, index: Int, name: String) = org.dashfoundation.dashsdk.persistence.entities
            .AccountEntity(walletId = walletId, accountType = type, accountIndex = index, accountTypeName = name)
        val queries = listOf(
            PlatformWalletPersistenceHandler.outpointQueryFor(
                account(0, 0, "Standard").copy(userIdentityId = ByteArray(32)),
                goldenTxid(0x00), 0, goldenScript(0x5b),
            ),
            PlatformWalletPersistenceHandler.outpointQueryFor(
                account(0, 2, "Standard").copy(standardTag = 1),
                goldenTxid(0x20), 7, goldenScript(0xc3),
            ),
            PlatformWalletPersistenceHandler.outpointQueryFor(
                account(3, 0, "IdentityTopUp").copy(registrationIndex = 4),
                goldenTxid(0x40), 1, ByteArray(0),
            ),
            PlatformWalletPersistenceHandler.outpointQueryFor(
                account(12, 1, "DashpayReceivingFunds").copy(
                    userIdentityId = goldenUserIdentity,
                    friendIdentityId = goldenFriendIdentity,
                ),
                goldenTxid(0x60), 3, goldenScript(0xd4),
            ),
        )

        val json = PlatformWalletPersistenceHandler.encodeOutpointQueries(queries)

        assertEquals(
            "Kotlin's classification batch drifted from the golden fixture the Rust deserializer is tested against",
            reconcileGolden()["outpointQueries"],
            kotlinx.serialization.json.Json.parseToJsonElement(json),
        )
    }

    /**
     * Drive the paged reconcile from one whole-inventory JSON blob — the
     * shape these tests describe an engine in — served through [FakeEngine]
     * in pages of 2, so a test describing more than a couple of rows walks
     * the real page loop rather than a single page. Every
     * still-unattributed TXO is filed under a default BIP44 account first
     * (see [attributeUnownedTxos]), which is also the account the
     * inventory's `typeTag 0 / index 0` rows resolve to.
     */
    private suspend fun PlatformWalletPersistenceHandler.reconcileInventory(
        inventoryJson: String,
    ): PlatformWalletPersistenceHandler.TxoReconcileReport {
        attributeUnownedTxos(walletId)
        return reconcileWith(FakeEngine(inventoryJson))
    }

    /**
     * File every still-unattributed TXO of [walletId] under a default
     * BIP44 account, seeding that account on first use.
     *
     * The classify pass asks the engine about a row by naming the account
     * the STORE filed it under, so a row with no resolvable owner carries no
     * claim and is counted instead of asked about; the heal pass refuses a
     * coin whose account tuple names no store account. Production rows
     * always resolve one, through the explicit link or the `core_addresses`
     * projection; these tests write TXOs straight through the changeset
     * callbacks without the account rows a real wallet load creates, so the
     * link is seeded here rather than in each test. Rows a test attributed
     * itself (the watch-only contact case) keep their own account.
     */
    private suspend fun attributeUnownedTxos(walletId: ByteArray): Long {
        db.walletDao().upsert(WalletEntity(walletId, networkRaw = Network.TESTNET.ffiValue))
        val existing = db.accountDao().getByKey(walletId, accountType = 0, accountIndex = 0)
        val ownerId = existing.firstOrNull()?.id
            ?: db.accountDao().insert(
                org.dashfoundation.dashsdk.persistence.entities.AccountEntity(
                    walletId = walletId,
                    accountType = 0,
                    accountIndex = 0,
                    accountTypeName = "Standard",
                ),
            )
        for (row in walletTxos(walletId)) {
            if (row.accountId == null && row.coreAddressId == null) {
                db.txoDao().upsert(row.copy(accountId = ownerId))
            }
        }
        return ownerId
    }

    /**
     * A stand-in for the native reconciler of one wallet, built from the
     * whole-inventory JSON a test writes out — the run bookkeeping
     * `platform_wallet::manager::txo_reconcile` keeps, reduced to what the
     * host can observe: a page budget per run ([budget]), the run's place in
     * the heal pass and the wallet's checkpoint (moved only by a page
     * reported applied), the page last read until it is reported, and the
     * guard each read holds until [releaseVerdicts]. Heal rows carry the
     * `healVerdict` the test wrote (the verdict is the engine's, never the
     * host's); classifications answer positionally out of the same
     * inventory: 1 unspent, 2 known-uncredited (the blob's `spent` list), 3
     * not-owned (its optional `notOwned` list), 0 neither. [retryStalePage]
     * answers from [staleRetryLimit], a number the fake picks, so a test
     * shows the host follows the engine's answer rather than a constant of
     * its own.
     *
     * The guard rules the host must keep are asserted on every call: no
     * read and no applied report while the last page's guard is held.
     */
    private class FakeEngine(inventoryJson: String, var budget: Int = 16) :
        PlatformWalletPersistenceHandler.TxoReconcileEngine {
        private val utxos: List<kotlinx.serialization.json.JsonObject>
        private val unspentKeys: Set<String>
        private val spentKeys: Set<String>
        private val notOwnedKeys: Set<String>

        /** Heal pages served, classification batches answered, and
         *  outpoints classified across those batches. Reads past the budget
         *  serve nothing and are not counted. */
        var pages = 0
            private set
        var batches = 0
            private set
        var classified = 0
            private set

        /** Every classification query received, in order. */
        val queries = ArrayList<kotlinx.serialization.json.JsonObject>()

        /** The inventory row each heal page started at, in order. */
        val healStarts = ArrayList<Int>()

        /** Every read, release and applied report, in order: `heal`,
         *  `classify []` / `classify`, `budget spent`, `release`,
         *  `heal applied`, and `classify applied <hex>` (`null` for the
         *  store's last page). */
        val events = ArrayList<String>()

        /** The stale counts the host asked [retryStalePage] about. */
        val staleAsks = ArrayList<Int>()
        var staleRetryLimit = 3

        /** Swap a read's answer: [healAnswer] gets the page the fake would
         *  serve, [classifyAnswer] the verdicts it would give. Either may
         *  return null (a failed call, which holds nothing). */
        var healAnswer: (suspend (served: String) -> String?)? = null
        var classifyAnswer: (suspend (queriesJson: String, verdicts: ByteArray) -> ByteArray?)? = null

        /** The guard of the last page read, until [releaseVerdicts]. */
        var held = false
            private set

        private var checkpoint: Checkpoint? = null
        private var healAfter = 0
        private var pagesLeft = 0
        private var pending: Pending? = null

        private sealed class Checkpoint {
            class Heal(val after: Int) : Checkpoint()
            class Classify(val after: ByteArray) : Checkpoint()
        }

        private sealed class Pending {
            /** A heal page; the row after it, or null for the last page. */
            class Heal(val next: Int?) : Pending()
            object Classify : Pending()
        }

        init {
            val root = kotlinx.serialization.json.Json
                .parseToJsonElement(inventoryJson).jsonObject
            fun keys(list: String) = root[list]?.jsonArray.orEmpty().map { it.jsonObject }
                .map { key(it["txid"]!!.jsonPrimitive.content, it["vout"]!!.jsonPrimitive.int) }.toSet()
            val inventory = root["utxos"]?.jsonArray?.map { it.jsonObject } ?: emptyList()
            // A contact's watch-only coin never enters a heal page
            // (`wallet_utxos_page`).
            utxos = inventory.filter { !isContact(it) }
            // Nor does a coin the engine holds only in a contact's chain
            // answer `unspent` for this wallet's row.
            unspentKeys = utxos.map { key(it["txid"]!!.jsonPrimitive.content, it["vout"]!!.jsonPrimitive.int) }.toSet()
            spentKeys = keys("spent")
            notOwnedKeys = keys("notOwned")
        }

        /** Claim a run: a fresh budget, and where the wallet's checkpoint
         *  says it starts — what the native begin hands the manager. */
        fun begin(): PlatformWalletPersistenceHandler.TxoReconcileStart {
            pagesLeft = budget
            pending = null
            return when (val at = checkpoint) {
                null -> {
                    healAfter = 0
                    PlatformWalletPersistenceHandler.TxoReconcileStart.NewCycle
                }
                is Checkpoint.Heal -> {
                    healAfter = at.after
                    PlatformWalletPersistenceHandler.TxoReconcileStart.HealResumed
                }
                is Checkpoint.Classify -> PlatformWalletPersistenceHandler.TxoReconcileStart.Classify(at.after)
            }
        }

        /** Take one page from the run's budget; false past it. */
        private fun takePage(): Boolean {
            assertFalse("a page is read while the last page's guard is held", held)
            if (pagesLeft == 0) {
                events += "budget spent"
                return false
            }
            pagesLeft--
            return true
        }

        override suspend fun healPage(limit: Int): String? {
            if (!takePage()) return """{"utxos":[],"hasMore":false,"budgetSpent":true}"""
            pages++
            healStarts += healAfter
            events += "heal"
            val slice = utxos.drop(healAfter).take(limit)
            val next = healAfter + slice.size
            val hasMore = slice.isNotEmpty() && next < utxos.size
            pending = Pending.Heal(if (hasMore) next else null)
            held = true
            val served = """{"utxos":[${slice.joinToString(",") { it.toString() }}],""" +
                """"hasMore":$hasMore,"budgetSpent":false}"""
            val answer = healAnswer.let { if (it == null) served else it(served) }
            if (answer == null) {
                // A failed read holds nothing, and names no page.
                held = false
                pending = null
            }
            return answer
        }

        override suspend fun healPageApplied(): Boolean? {
            assertFalse("a heal page is reported while its guard is held", held)
            events += "heal applied"
            (pending as? Pending.Heal)?.let { page ->
                page.next?.let { healAfter = it }
                checkpoint = page.next?.let { Checkpoint.Heal(it) } ?: Checkpoint.Classify(ByteArray(0))
            }
            pending = null
            return pagesLeft > 0
        }

        override suspend fun classify(queriesJson: String): PlatformWalletPersistenceHandler.OutpointVerdicts? {
            val batch = kotlinx.serialization.json.Json.parseToJsonElement(queriesJson).jsonArray
            if (!takePage()) {
                return PlatformWalletPersistenceHandler.OutpointVerdicts(ByteArray(batch.size), budgetSpent = true)
            }
            batches++
            events += if (batch.isEmpty()) "classify []" else "classify"
            pending = Pending.Classify
            held = true
            classified += batch.size
            val verdicts = ByteArray(batch.size)
            for ((i, query) in batch.withIndex()) {
                val q = query.jsonObject
                queries += q
                // Every query must name the account the store filed the
                // coin under and the script it recorded — that claim is
                // the whole reason the engine can answer NOT_OWNED. The
                // real deserializer rejects the WHOLE batch on a missing
                // key, so this fake does too rather than answering it.
                for (k in RUST_REQUIRED_QUERY_KEYS) {
                    requireNotNull(q[k]) { "missing field `$k` in classification query $q" }
                }
                val k = key(q["txid"]!!.jsonPrimitive.content, q["vout"]!!.jsonPrimitive.int)
                verdicts[i] = when {
                    // A contact's watch-only chain gets no verdict at all
                    // (`classify_outpoints`).
                    isContact(q) -> 0
                    k in notOwnedKeys -> 3
                    k in unspentKeys -> 1
                    k in spentKeys -> 2
                    else -> 0
                }
            }
            val answer = classifyAnswer.let { if (it == null) verdicts else it(queriesJson, verdicts) }
            if (answer == null) {
                held = false
                pending = null
                return null
            }
            return PlatformWalletPersistenceHandler.OutpointVerdicts(answer)
        }

        override suspend fun classifyPageApplied(nextAfter: ByteArray?): Boolean? {
            assertFalse("a store page is reported while its guard is held", held)
            events += "classify applied ${nextAfter?.toHex()}"
            if (pending == Pending.Classify) {
                checkpoint = nextAfter?.let { Checkpoint.Classify(it) }
            }
            pending = null
            return pagesLeft > 0
        }

        override fun releaseVerdicts() {
            if (held) events += "release"
            held = false
        }

        override fun retryStalePage(staleInARow: Int): Boolean {
            staleAsks += staleInARow
            return staleInARow <= staleRetryLimit
        }

        private fun key(txidHex: String, vout: Int) = "$txidHex:$vout"

        /** A row or query of a DashPay external (contact) account. */
        private fun isContact(row: kotlinx.serialization.json.JsonObject) =
            row["typeTag"]?.jsonPrimitive?.int == 13

        companion object {
            /** The rs-unified-sdk-jni `OutpointQuery` keys with no serde
             *  default (its flattened `UtxoAccountTuple`, the outpoint and
             *  the script): omitting any one fails the whole classification
             *  batch with `malformed outpoint queries: missing field …`. */
            val RUST_REQUIRED_QUERY_KEYS = listOf(
                "typeTag", "standardTag", "index", "registrationIndex", "keyClass", "txid", "vout", "scriptHex",
            )
        }
    }

    // ── Credit verdicts at the changeset seam (dashpay/platform#4638 Part 1) ──
    //
    // Port of the Swift `BornSpentTxoPersistTests`. The shape the verdicts
    // exist for (rust-dashcore#992, dashpay/platform#4575): a coin is spent
    // by a transaction with no wallet-owned output (a CoinJoin collateral
    // burn — sole `OP_RETURN` output) that the engine processed while the
    // coin was not yet in its UTXO set, so the spender matched nothing and
    // was discarded. When the funding record is (re)emitted it still
    // classifies the output `Received`, a `utxos_added` entry is derived
    // from that role, and — without the verdict — the row is written
    // UNSPENT for a coin the engine never held. The restore path then hands
    // it back to the engine on every launch. With the verdict the row is
    // written spent at creation and the restore emits nothing for it.

    private val bornSpentFundingTxid = ByteArray(32) { 0x61 }
    private val bornSpentOtherTxid = ByteArray(32) { 0x62 }
    private val bornSpentAddress = "yBornSpentFixtureAddr"

    private class CreditVerdict(val txid: ByteArray, val vout: Int, val code: Byte, val height: Int = 0)

    /** The verdict slot alone, inside whatever bracket the caller opened. */
    private fun stageVerdicts(
        h: PlatformWalletPersistenceHandler,
        vararg verdicts: CreditVerdict,
        wallet: ByteArray = walletId,
    ): Int {
        val outpoints = ByteArray(verdicts.size * 36)
        verdicts.forEachIndexed { i, v ->
            System.arraycopy(makeOutpoint(v.txid, v.vout), 0, outpoints, i * 36, 36)
        }
        return h.onWalletChangesetUtxoVerdicts(
            wallet,
            outpoints,
            ByteArray(verdicts.size) { verdicts[it].code },
            IntArray(verdicts.size) { verdicts[it].height },
            verdicts.size,
        )
    }

    /** One `utxos_added` entry for `txid:vout`, inside whatever bracket the caller opened. */
    private fun stageBornSpentUtxo(h: PlatformWalletPersistenceHandler, txid: ByteArray, vout: Int = 0): Int =
        h.onWalletChangesetUtxoAdded(
            walletId, txid, vout, 19_549, bornSpentAddress, ByteArray(25) { 6 },
            2_391_743, false, true, false, false,
        )

    private fun verdictRound(
        h: PlatformWalletPersistenceHandler = handler,
        success: Boolean = true,
        body: () -> Unit,
    ) {
        h.onChangesetBegin(walletId)
        body()
        h.onChangesetEnd(walletId, success)
    }

    private val observedSpent = PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_OBSERVED_SPENT
    private val doomed = PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_DOOMED
    private val uncredited = PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_UNCREDITED

    @Test
    fun aVerdictVetoesTheRedeliveryClearAndItsAbsenceDoesNot() = runTest {
        // Without a verdict, a redelivery of a spent, unlinked row clears
        // the flag (the wallet is handing the coin back as unspent — the
        // recovery rule). With ANY verdict the clear is vetoed: the record
        // merely still names the output as ours, the engine does not hold it.
        seedWalletWithAddress(walletId, bornSpentAddress)
        val outpoint = makeOutpoint(bornSpentFundingTxid, 0)
        verdictRound {
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, observedSpent, 2_402_896))
            stageBornSpentUtxo(handler, bornSpentFundingTxid)
        }
        assertTrue(db.txoDao().getByOutpoint(outpoint)!!.isSpent)

        // Redelivered with a context-free verdict: stays spent.
        verdictRound {
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, uncredited))
            stageBornSpentUtxo(handler, bornSpentFundingTxid)
        }
        assertTrue(db.txoDao().getByOutpoint(outpoint)!!.isSpent)
        assertTrue(handler.onLoadWalletList().single().utxos.isEmpty())

        // Redelivered with no verdict at all: the engine credited it again
        // (a reorg of the spender), and the row follows the wallet.
        verdictRound { stageBornSpentUtxo(handler, bornSpentFundingTxid) }
        assertFalse(db.txoDao().getByOutpoint(outpoint)!!.isSpent)
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)
    }

    @Test
    fun aVerdictKeepsASweepStampOnARedeliveredRow() = runTest {
        // The veto covers the whole clear, the stamp included: a sweep-held
        // row redelivered with a verdict keeps both its flag and its stamp,
        // exactly as Swift leaves `supersededByTxid` alone.
        seedWalletWithAddress(walletId, bornSpentAddress)
        val outpoint = makeOutpoint(bornSpentFundingTxid, 0)
        val winner = ByteArray(32) { 0x63 }
        verdictRound { stageBornSpentUtxo(handler, bornSpentFundingTxid) }
        db.txoDao().upsert(
            db.txoDao().getByOutpoint(outpoint)!!.copy(isSpent = true, supersededByTxid = winner),
        )
        verdictRound {
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, uncredited))
            stageBornSpentUtxo(handler, bornSpentFundingTxid)
        }
        val row = db.txoDao().getByOutpoint(outpoint)!!
        assertTrue(row.isSpent)
        assertTrue(winner.contentEquals(row.supersededByTxid))
    }

    /** A credited re-delivery of the [seedFundedCoin] coin at `fundingTxid:0`, inside whatever bracket the caller opened. */
    private fun redeliverFundedCoin(h: PlatformWalletPersistenceHandler, fundingTxid: ByteArray): Int =
        h.onWalletChangesetUtxoAdded(
            walletId, fundingTxid, 0, 100_000, "yUtxoAddr", ByteArray(25) { 6 },
            100, false, true, false, false,
        )

    /**
     * Seed a funded coin linked to a spender recorded at [spenderContext],
     * then deliver it with an observed-spent verdict (a block spent it). The
     * coin is spent and keeps its link. Returns the coin's outpoint.
     */
    private suspend fun seedLinkedCoinMarkedSpentByAVerdict(
        fundingTxid: ByteArray,
        spender: ByteArray,
        spenderContext: Int,
    ): ByteArray {
        val coin = seedFundedCoin(fundingTxid)
        recordMempoolSpend(spender, coin, context = spenderContext)
        val linked = db.txoDao().getByOutpoint(coin)!!
        assertTrue("sanity: linked to the spender", spender.contentEquals(linked.spendingTxid))
        verdictRound {
            stageVerdicts(handler, CreditVerdict(fundingTxid, 0, observedSpent, 2_402_896))
            redeliverFundedCoin(handler, fundingTxid)
        }
        val marked = db.txoDao().getByOutpoint(coin)!!
        assertTrue("the observed-spent verdict marks the coin spent", marked.isSpent)
        assertTrue("and keeps the existing link", spender.contentEquals(marked.spendingTxid))
        assertTrue(handler.onLoadWalletList().single().utxos.none { it.prevTxid.contentEquals(fundingTxid) })
        return coin
    }

    @Test
    fun aMempoolSpenderLinkDoesNotMakeAnObservedSpentVerdictPermanent() = runTest {
        // The reviewer's sequence: a coin linked to a mempool (context 0)
        // spender, still unspent; an observed-spent verdict marks it spent
        // with the link kept; a reorg then hands the coin back — the engine
        // credits it again and re-delivers it with no verdict. A mempool link
        // is not settled evidence (Swift's `upsertUtxo` checks the spender's
        // context), so the re-delivery clears the flag and the coin is
        // restored again, now and after a restart.
        val fundingTxid = ByteArray(32) { 0x71 }
        val spender = ByteArray(32) { 0x72 }
        val coin = seedFundedCoin(fundingTxid)
        recordMempoolSpend(spender, coin, context = 0)
        assertFalse("sanity: a mempool link leaves the coin unspent", db.txoDao().getByOutpoint(coin)!!.isSpent)
        verdictRound {
            stageVerdicts(handler, CreditVerdict(fundingTxid, 0, observedSpent, 2_402_896))
            redeliverFundedCoin(handler, fundingTxid)
        }
        val marked = db.txoDao().getByOutpoint(coin)!!
        assertTrue("the observed-spent verdict marks the coin spent", marked.isSpent)
        assertTrue("and keeps the mempool link", spender.contentEquals(marked.spendingTxid))
        assertTrue(handler.onLoadWalletList().single().utxos.isEmpty())

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val recovered = db.txoDao().getByOutpoint(coin)!!
        assertFalse("the credited re-delivery clears the verdict's flag", recovered.isSpent)
        assertTrue("the spend attribution is kept", spender.contentEquals(recovered.spendingTxid))
        assertEquals("a linked row keeps its vin index", 0, recovered.spendingInputIndex)
        assertNull(recovered.supersededByTxid)
        assertTrue(
            "the restore set includes the coin again",
            handler.onLoadWalletList().single().utxos.any { it.prevTxid.contentEquals(fundingTxid) && it.vout == 0 },
        )
        assertTrue(
            "and so does a relaunch's",
            newHandler().onLoadWalletList().single().utxos.any { it.prevTxid.contentEquals(fundingTxid) && it.vout == 0 },
        )
    }

    // The control: the same sequence with the linked spender IS-locked
    // (context 1) or in a block (context 2). Confirmed evidence on record
    // is never displaced by a re-delivery, so the coin stays spent and out
    // of the restore set, now and after a restart.
    private suspend fun assertASettledSpenderKeepsTheCoinSpent(spenderContext: Int) {
        val fundingTxid = ByteArray(32) { 0x73 }
        val spender = ByteArray(32) { 0x74 }
        val coin = seedLinkedCoinMarkedSpentByAVerdict(fundingTxid, spender, spenderContext)

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val kept = db.txoDao().getByOutpoint(coin)!!
        assertTrue("context $spenderContext: the settled spender keeps the coin spent", kept.isSpent)
        assertTrue(spender.contentEquals(kept.spendingTxid))
        assertTrue(
            "context $spenderContext: and out of the restore set",
            newHandler().onLoadWalletList().single().utxos.none { it.prevTxid.contentEquals(fundingTxid) },
        )
    }

    @Test
    fun anInstantSendLockedSpenderLinkKeepsAnObservedSpentVerdictAcrossACreditedRedelivery() = runTest {
        assertASettledSpenderKeepsTheCoinSpent(spenderContext = 1)
    }

    @Test
    fun anInBlockSpenderLinkKeepsAnObservedSpentVerdictAcrossACreditedRedelivery() = runTest {
        assertASettledSpenderKeepsTheCoinSpent(spenderContext = 2)
    }

    /** An asset-lock row funded by [lockTxid] (credit output 0) at [statusRaw]. */
    private suspend fun seedAssetLockFundedBy(lockTxid: ByteArray, statusRaw: Int) {
        db.assetLockDao().upsert(
            AssetLockEntity(
                outPointHex = encodeOutPointHex(makeOutpoint(lockTxid, 0)),
                walletId = walletId,
                transactionBytes = ByteArray(10) { 5 },
                fundingTypeRaw = 0,
                identityIndexRaw = 0,
                amountDuffs = 50_000,
                statusRaw = statusRaw,
            ),
        )
    }

    @Test
    fun aFinalizedAssetLockSpenderWithNoStoredRowKeepsTheCoinSpentAcrossACreditedRedelivery() = runTest {
        // An asset-lock spender's own row is often missing (or stuck at
        // mempool context): the lock burns its value into the payload, so
        // nothing may ever record it. The lock's status is the finality
        // signal that arrives — the restore guard (#4336) already trusts
        // it, and the re-delivery clear must too, or the coin reads
        // unspent until the next load re-marks it.
        val fundingTxid = ByteArray(32) { 0x7b }
        val spender = ByteArray(32) { 0x7c }
        val coin = seedLinkedCoinMarkedSpentByAVerdict(fundingTxid, spender, spenderContext = 0)
        // Drop the spender's row but keep the link: the FK would null it,
        // so switch enforcement off for the rest of this test.
        db.openHelper.writableDatabase.execSQL("PRAGMA foreign_keys=OFF")
        db.transactionDao().deleteByTxid(spender)
        assertNull("sanity: the spender has no stored row", db.transactionDao().getByTxid(spender))
        assertTrue("sanity: the link survives", spender.contentEquals(db.txoDao().getByOutpoint(coin)!!.spendingTxid))
        seedAssetLockFundedBy(spender, statusRaw = 2)

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val kept = db.txoDao().getByOutpoint(coin)!!
        assertTrue("an InstantSend-locked asset lock keeps the coin spent", kept.isSpent)
        assertTrue(spender.contentEquals(kept.spendingTxid))
    }

    @Test
    fun aFinalizedAssetLockSpenderAtMempoolContextKeepsTheCoinSpentAcrossACreditedRedelivery() = runTest {
        // The same, with the spender's row present but still at mempool
        // context — on its own not settled evidence, but the lock is.
        val fundingTxid = ByteArray(32) { 0x7d }
        val spender = ByteArray(32) { 0x7e }
        val coin = seedLinkedCoinMarkedSpentByAVerdict(fundingTxid, spender, spenderContext = 0)
        seedAssetLockFundedBy(spender, statusRaw = 2)

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val kept = db.txoDao().getByOutpoint(coin)!!
        assertTrue("an InstantSend-locked asset lock keeps the coin spent", kept.isSpent)
        assertTrue(spender.contentEquals(kept.spendingTxid))
        assertTrue(
            "and out of the restore set",
            newHandler().onLoadWalletList().single().utxos.none { it.prevTxid.contentEquals(fundingTxid) },
        )
    }

    @Test
    fun anAssetLockBelowInstantSendLockedDoesNotKeepAMempoolSpentCoinSpent() = runTest {
        // A lock that has only been broadcast is not final: the mempool
        // spender can still be dropped, so the credited re-delivery clears
        // the flag exactly as for any other mempool link.
        val fundingTxid = ByteArray(32) { 0x7f }
        val spender = ByteArray(32) { 0x70 }
        val coin = seedLinkedCoinMarkedSpentByAVerdict(fundingTxid, spender, spenderContext = 0)
        seedAssetLockFundedBy(spender, statusRaw = 1)

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val recovered = db.txoDao().getByOutpoint(coin)!!
        assertFalse("a broadcast-only lock does not hold the flag", recovered.isSpent)
        assertTrue("the spend attribution is kept", spender.contentEquals(recovered.spendingTxid))
    }

    /**
     * A 32-byte txid whose bytes all differ, so a lookup that forgets the
     * display-order reversal the asset-lock table is keyed by misses.
     */
    private fun asymmetricTxid(seed: Int): ByteArray = ByteArray(32) { (seed + it).toByte() }

    /**
     * A coin held spent and linked to a mempool-context [spender] that
     * funds an asset lock at [lockStatus]; returns the coin's outpoint.
     */
    private suspend fun seedCoinSpentByAnAssetLock(
        fundingTxid: ByteArray,
        spender: ByteArray,
        lockStatus: Int,
    ): ByteArray {
        val coin = seedLinkedCoinMarkedSpentByAVerdict(fundingTxid, spender, spenderContext = 0)
        seedAssetLockFundedBy(spender, statusRaw = lockStatus)
        return coin
    }

    @Test
    fun shouldRefuseAReleaseOfACoinWhoseMempoolSpenderFundsALockedAssetLock() = runTest {
        // The sweep-release veto reads "settled" the way the re-delivery
        // clear does: a spender whose asset lock the network has locked is
        // final whatever its own row's context says, so a release naming
        // its coin is refused.
        val fundingTxid = asymmetricTxid(0x10)
        val spender = asymmetricTxid(0x40)
        val coin = seedCoinSpentByAnAssetLock(fundingTxid, spender, lockStatus = 2)

        sweepRound(walletId, losers = listOf(asymmetricTxid(0x60)), winner = asymmetricTxid(0x80), released = listOf(coin))

        val kept = db.txoDao().getByOutpoint(coin)!!
        assertTrue("an InstantSend-locked asset lock vetoes the release", kept.isSpent)
        assertTrue(spender.contentEquals(kept.spendingTxid))
        assertTrue(handler.onLoadWalletList().single().utxos.none { it.prevTxid.contentEquals(fundingTxid) })
    }

    @Test
    fun shouldFreeAReleasedCoinWhoseMempoolSpenderFundsABroadcastOnlyAssetLock() = runTest {
        // The control: a lock that has only been broadcast is not final,
        // and a bare mempool claimant never vetoes a release.
        val fundingTxid = asymmetricTxid(0x11)
        val spender = asymmetricTxid(0x41)
        val coin = seedCoinSpentByAnAssetLock(fundingTxid, spender, lockStatus = 1)

        sweepRound(walletId, losers = listOf(asymmetricTxid(0x61)), winner = asymmetricTxid(0x81), released = listOf(coin))

        assertFalse("a broadcast-only lock does not veto", db.txoDao().getByOutpoint(coin)!!.isSpent)
    }

    @Test
    fun shouldRefuseAReleaseOfACoinWhoseMempoolSpenderFundsAConsumedAssetLock() = runTest {
        // Every status from InstantSendLocked on is settled for the veto,
        // including a lock already consumed on Platform.
        val fundingTxid = asymmetricTxid(0x17)
        val spender = asymmetricTxid(0x47)
        val coin = seedCoinSpentByAnAssetLock(fundingTxid, spender, lockStatus = 4)

        sweepRound(walletId, losers = listOf(asymmetricTxid(0x69)), winner = asymmetricTxid(0x87), released = listOf(coin))

        val kept = db.txoDao().getByOutpoint(coin)!!
        assertTrue("a consumed asset lock vetoes the release", kept.isSpent)
        assertTrue(spender.contentEquals(kept.spendingTxid))
    }

    @Test
    fun aSpentRowLinkedToAMempoolSpenderIsClearedByACreditedRedelivery() = runTest {
        // No verdict involved: a spent row whose link names a mempool
        // spender (here a legacy flag and stamp) is cleared when the wallet
        // hands the coin back as unspent, its stamp with it; the link
        // stays. Before this rule ANY link kept the flag. An unlinked spent
        // row clears too, and drops its stale vin index, as in Swift.
        val fundingTxid = ByteArray(32) { 0x78 }
        val spender = ByteArray(32) { 0x79 }
        val stamp = ByteArray(32) { 0x7a }
        val coin = seedFundedCoin(fundingTxid)
        recordMempoolSpend(spender, coin)
        db.txoDao().upsert(
            db.txoDao().getByOutpoint(coin)!!.copy(isSpent = true, supersededByTxid = stamp),
        )

        verdictRound { redeliverFundedCoin(handler, fundingTxid) }

        val cleared = db.txoDao().getByOutpoint(coin)!!
        assertFalse(cleared.isSpent)
        assertNull("the stamp clears with the flag", cleared.supersededByTxid)
        assertTrue("the link is kept", spender.contentEquals(cleared.spendingTxid))
        assertEquals(0, cleared.spendingInputIndex)
        assertEquals(1, handler.onLoadWalletList().single().utxos.size)

        // Unlinked, with a stale index: cleared, index dropped.
        db.txoDao().upsert(
            db.txoDao().getByOutpoint(coin)!!.copy(isSpent = true, spendingTxid = null, spendingInputIndex = 3),
        )
        verdictRound { redeliverFundedCoin(handler, fundingTxid) }
        val unlinked = db.txoDao().getByOutpoint(coin)!!
        assertFalse(unlinked.isSpent)
        assertNull(unlinked.spendingInputIndex)
    }

    @Test
    fun verdictsDoNotOutliveTheirRound() = runTest {
        // A verdict for an outpoint the round never delivers is dropped with
        // the round, and a later round delivering that outpoint without a
        // verdict writes it unspent as ever.
        seedWalletWithAddress(walletId, bornSpentAddress)
        verdictRound {
            stageVerdicts(handler, CreditVerdict(bornSpentOtherTxid, 0, observedSpent, 2_402_896))
            stageBornSpentUtxo(handler, bornSpentFundingTxid)
        }
        assertFalse(db.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0))!!.isSpent)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(bornSpentOtherTxid, 0)))

        verdictRound { stageBornSpentUtxo(handler, bornSpentOtherTxid) }
        assertFalse(db.txoDao().getByOutpoint(makeOutpoint(bornSpentOtherTxid, 0))!!.isSpent)
    }

    @Test
    fun aVerdictForAnUnknownWalletOrOutsideARoundIsAcceptedAndIgnored() = runTest {
        // The same contract as every other per-kind callback for an unknown
        // wallet: accepted, nothing written. Rust only fires the slot inside
        // a round; outside one there is nothing to scope it to.
        val stranger = ByteArray(32) { 0x7e }
        assertEquals(
            0,
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, observedSpent), wallet = stranger),
        )
        handler.onChangesetBegin(stranger)
        assertEquals(
            0,
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, observedSpent), wallet = stranger),
        )
        handler.onChangesetEnd(stranger, success = true)
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0)))
    }

    @Test
    fun aMalformedVerdictBatchFailsTheCallback() {
        // A verdict silently dropped is a phantom coin the store hands back
        // to the engine at the next load, so a batch whose arrays do not
        // match its count fails the round instead of being half-read.
        handler.onChangesetBegin(walletId)
        assertEquals(
            1,
            handler.onWalletChangesetUtxoVerdicts(walletId, ByteArray(36), ByteArray(2), IntArray(2), 2),
        )
        handler.onChangesetEnd(walletId, success = false)
    }

    @Test
    fun aRolledBackRoundLeavesNoRow() = runTest {
        // A rolled-back round leaves neither the row nor the verdict behind.
        seedWalletWithAddress(walletId, bornSpentAddress)
        verdictRound(success = false) {
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, observedSpent, 2_402_896))
            stageBornSpentUtxo(handler, bornSpentFundingTxid)
        }
        assertNull(db.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0)))
        assertTrue(handler.onLoadWalletList().single().utxos.isEmpty())

        verdictRound { stageBornSpentUtxo(handler, bornSpentFundingTxid) }
        assertFalse(
            "the rolled-back verdict did not survive into a later round",
            db.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0))!!.isSpent,
        )
    }

    @Test
    fun eachVerdictDecidesItsNewRowAndTheRoundLogsOneLineOfCounts() = runTest {
        // An observed-spent (vout 0) or doomed (vout 1) verdict writes the
        // new row spent at creation, with no spender invented, and keeps it
        // out of the restore. A context-free uncredited verdict (vout 2)
        // never marks the row spent: the engine only said "not credited",
        // and the spender's own record or the sweep callback settles it.
        // What it does change is the redelivery clear.
        seedWalletWithAddress(walletId, bornSpentAddress)
        org.robolectric.shadows.ShadowLog.clear()
        verdictRound {
            assertEquals(
                0,
                stageVerdicts(
                    handler,
                    CreditVerdict(bornSpentFundingTxid, 0, observedSpent, 2_402_896),
                    CreditVerdict(bornSpentFundingTxid, 1, doomed),
                    CreditVerdict(bornSpentFundingTxid, 2, uncredited),
                ),
            )
            for (vout in 0..2) assertEquals(0, stageBornSpentUtxo(handler, bornSpentFundingTxid, vout))
        }
        for (vout in 0..1) {
            val coin = db.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, vout))!!
            assertTrue(coin.isSpent)
            assertNull("the spender was never recorded", coin.spendingTxid)
            assertNull(coin.spendingInputIndex)
            assertNull(coin.supersededByTxid)
            assertEquals(19_549L, coin.amount)
        }
        assertFalse(storedIsSpent(bornSpentFundingTxid, 2))
        assertEquals(
            "only the uncredited coin is restored",
            listOf(2),
            handler.onLoadWalletList().single().utxos.map { it.vout },
        )
        val lines = org.robolectric.shadows.ShadowLog.getLogs()
            .map { it.msg }
            .filter { it.startsWith("txo credit verdicts:") }
        assertEquals(
            listOf("txo credit verdicts: observedSpent=1 doomed=1 alreadySpent=0 uncredited=1 roundSuccess=true"),
            lines,
        )
        val txidHex = bornSpentFundingTxid.toHex()
        assertTrue(
            "no txid, outpoint or address in any persistence log line",
            org.robolectric.shadows.ShadowLog.getLogs().none {
                it.msg.contains(txidHex) || it.msg.contains(bornSpentAddress)
            },
        )

        // A redelivery of an already-spent row counts as such, not as a new spend.
        org.robolectric.shadows.ShadowLog.clear()
        verdictRound {
            stageVerdicts(handler, CreditVerdict(bornSpentFundingTxid, 0, observedSpent, 2_402_896))
            stageBornSpentUtxo(handler, bornSpentFundingTxid, 0)
        }
        assertEquals(
            listOf("txo credit verdicts: observedSpent=0 doomed=0 alreadySpent=1 uncredited=0 roundSuccess=true"),
            org.robolectric.shadows.ShadowLog.getLogs().map { it.msg }.filter { it.startsWith("txo credit verdicts:") },
        )

        // A round with no verdict logs nothing.
        org.robolectric.shadows.ShadowLog.clear()
        verdictRound { stageBornSpentUtxo(handler, bornSpentOtherTxid) }
        assertTrue(
            org.robolectric.shadows.ShadowLog.getLogs().none { it.msg.startsWith("txo credit verdicts:") },
        )
    }

    @Test
    fun aRestartRestoresNothingForABornSpentRow() = runTest {
        // The acceptance shape: after the round that wrote the row spent, a
        // relaunch — a fresh handler over the same ON-DISK store, reopened —
        // restores zero coins for the wallet, and so does the relaunch after
        // that. The phantom never comes back.
        acrossRelaunches(
            "born-spent-restart.db",
            bornSpentAddress,
            firstLaunch = { h, store ->
                verdictRound(h) {
                    stageVerdicts(h, CreditVerdict(bornSpentFundingTxid, 0, observedSpent, 2_402_896))
                    stageBornSpentUtxo(h, bornSpentFundingTxid)
                }
                assertTrue(store.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0))!!.isSpent)
                assertTrue(h.onLoadWalletList().single().utxos.isEmpty())
            },
            relaunch = { h, store ->
                val restore = h.onLoadWalletList().single()
                assertTrue(store.txoDao().getByOutpoint(makeOutpoint(bornSpentFundingTxid, 0))!!.isSpent)
                assertTrue("a relaunch restores nothing for the burned coin", restore.utxos.isEmpty())
            },
        )
    }
}

/**
 * Room open-helper factory that fails exactly one prepared statement —
 * the one whose SQL starts with [failingSqlPrefix] — once [armed], and
 * delegates every other read and write to real SQLite. A write fails when
 * it is compiled, so it must not have been compiled (and cached by Room)
 * before the injector is armed.
 *
 * Faults ONE query rather than dropping its table: `asset_locks` is read
 * by three independent restore builders, so a table-level fault proves
 * nothing about the isolation of any single one of them.
 */
private class SingleStatementFaultInjector(
    private val failingSqlPrefix: String,
) : SupportSQLiteOpenHelper.Factory {
    private val real = FrameworkSQLiteOpenHelperFactory()

    /** Off while the fixture is seeded, then flipped on by the test. */
    var armed: Boolean = false

    override fun create(
        configuration: SupportSQLiteOpenHelper.Configuration,
    ): SupportSQLiteOpenHelper = Helper(real.create(configuration))

    private inner class Helper(
        private val delegate: SupportSQLiteOpenHelper,
    ) : SupportSQLiteOpenHelper by delegate {
        override val writableDatabase: SupportSQLiteDatabase
            get() = Db(delegate.writableDatabase)
        override val readableDatabase: SupportSQLiteDatabase
            get() = Db(delegate.readableDatabase)
    }

    private inner class Db(
        private val delegate: SupportSQLiteDatabase,
    ) : SupportSQLiteDatabase by delegate {
        private fun shouldFail(query: SupportSQLiteQuery) =
            armed && query.sql.startsWith(failingSqlPrefix)

        override fun query(query: SupportSQLiteQuery): Cursor =
            if (shouldFail(query)) throw SQLiteException("injected read failure: ${query.sql}")
            else delegate.query(query)

        override fun query(
            query: SupportSQLiteQuery,
            cancellationSignal: CancellationSignal?,
        ): Cursor =
            if (shouldFail(query)) throw SQLiteException("injected read failure: ${query.sql}")
            else delegate.query(query, cancellationSignal)

        override fun compileStatement(sql: String): SupportSQLiteStatement =
            if (armed && sql.startsWith(failingSqlPrefix)) throw SQLiteException("injected write failure: $sql")
            else delegate.compileStatement(sql)
    }
}
