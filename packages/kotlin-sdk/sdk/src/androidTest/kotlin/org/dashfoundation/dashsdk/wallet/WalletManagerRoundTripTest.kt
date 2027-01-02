package org.dashfoundation.dashsdk.wallet

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.ByteBuffer
import java.security.MessageDigest
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.VerdictRoundTestHook
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.encodeOutPointHex
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.TransactionEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.makeOutpoint
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.AssumptionViolatedException
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Instrumented round-trip: create a manager, create a wallet from a fixed
 * test mnemonic OFFLINE (the FFI derives locally — `createTrusted` only
 * builds the client, it does not connect), assert Room rows landed via the
 * persistence callbacks, then build a NEW manager against the same DB and
 * [PlatformWalletManager.loadPersistedWallets] to confirm the wallet is
 * restored watch-only.
 *
 * Requires an emulator/device (native lib + Android Keystore). Do NOT run
 * in the JVM unit suite — it is the wallet-manager analog of
 * [org.dashfoundation.dashsdk.FfiSmokeTest]. Orchestrator note: gate this
 * behind `connectedDebugAndroidTest`.
 */
@RunWith(AndroidJUnit4::class)
class WalletManagerRoundTripTest {

    // BIP39 English test vector (all-zero entropy).
    private val testMnemonic =
        "abandon abandon abandon abandon abandon abandon abandon abandon " +
            "abandon abandon abandon about"

    // BIP39 English test vector (entropy 0x7f repeated).
    private val otherTestMnemonic =
        "legal winner thank year wave sausage worth useful legal winner thank yellow"

    /** How long a test waits for Rust to announce a balance state. */
    private val stateWaitMs = 30_000L

    private lateinit var db: DashDatabase
    private lateinit var walletStorage: WalletStorage
    private lateinit var sdk: Sdk

    @Before
    fun setUp() = runBlocking {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        db = DashDatabase.createInMemory(context)
        walletStorage = WalletStorage(context)
        // Testnet, no overrides → offline client build (no connection made).
        sdk = Sdk.create(SdkConfig(network = Network.TESTNET))
    }

    @After
    fun tearDown() {
        runCatching { db.close() }
        runCatching { sdk.close() }
    }

    @Test
    fun walletCreateAndReloadRoundTrip() = runBlocking {
        val walletId: ByteArray

        // ── First manager: create the wallet from the fixed mnemonic ──
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            val created = manager.createWallet(
                mnemonic = testMnemonic,
                name = "round-trip",
                createDefaultAccounts = true,
            )
            walletId = created.walletId
            assertEquals("wallet id is 32 bytes", 32, walletId.size)

            // The map is keyed by walletId hex.
            assertNotNull(manager.wallet(forWalletId = walletId))

            // Persistence callbacks (fired synchronously from create) must
            // have written the wallet row + at least one account with an xpub.
            val walletRow = db.walletDao().getByWalletId(walletId)
            assertNotNull("wallet row persisted", walletRow)
            assertEquals(Network.TESTNET.ffiValue, walletRow!!.networkRaw)

            val accounts = db.accountDao().observeByWallet(walletId).first()
            assertTrue("at least one account persisted", accounts.isNotEmpty())
            assertTrue(
                "at least one account carries an xpub (restorable)",
                accounts.any { it.accountExtendedPubKeyBytes?.isNotEmpty() == true },
            )

            // The mnemonic must be retrievable keyed by the derived id.
            assertEquals(testMnemonic, walletStorage.retrieveMnemonic(walletId))
        }

        // ── Second manager: reload from persistence (watch-only) ──
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            val restored = reloaded.loadPersistedWallets()
            assertTrue("at least one wallet restored", restored.isNotEmpty())
            val match = reloaded.wallet(forWalletId = walletId)
            assertNotNull("the created wallet is restored by id", match)
            assertTrue(walletId.contentEquals(match!!.walletId))
        }
    }

    /**
     * A [WalletManagerStore] told to store post-quantum addresses: a new
     * wallet derives them, their rows reach Room, and a store opened over the
     * same database hands them back to Rust with none left to derive. One
     * without the option holds none.
     */
    @Test
    fun postQuantumAddressesRoundTripThroughAStoreThatKeepsThem() = runBlocking {
        val storing = WalletManagerStore(db, walletStorage, biometricGate = null, storesP2pqkhAddresses = true)
        val walletId: ByteArray
        val derived: List<P2pqkhAddress>
        try {
            val wallet = storing.activate(Network.TESTNET, sdk).createWallet(
                mnemonic = testMnemonic,
                name = "post-quantum-round-trip",
                createDefaultAccounts = true,
            )
            walletId = wallet.walletId
            derived = wallet.p2pqkhAddresses().map { it.address }
            assertTrue("a new wallet derives its addresses", derived.isNotEmpty())
            assertEquals(0L, wallet.p2pqkhAddressesToDerive())
            val stored = db.platformP2pqkhAddressDao().byWallet(walletId).map { it.addressHash.toList() }
            assertEquals(derived.map { it.hash.toList() }.toSet(), stored.toSet())
            // A stored hash alone gives the same address, in the order asked.
            assertEquals(derived.reversed(), wallet.p2pqkhAddressForms(derived.reversed().map { it.hash }))
        } finally {
            storing.closeAll()
        }

        val reopened = WalletManagerStore(db, walletStorage, biometricGate = null, storesP2pqkhAddresses = true)
        try {
            val manager = reopened.activate(Network.TESTNET, sdk)
            manager.loadPersistedWallets()
            val restored = manager.wallet(forWalletId = walletId)!!
            assertEquals(derived.toSet(), restored.p2pqkhAddresses().map { it.address }.toSet())
            assertEquals(0L, restored.p2pqkhAddressesToDerive())
        } finally {
            reopened.closeAll()
        }

        val plain = WalletManagerStore(db, walletStorage)
        try {
            val manager = plain.activate(Network.TESTNET, sdk)
            manager.loadPersistedWallets()
            assertTrue(manager.wallet(forWalletId = walletId)!!.p2pqkhAddresses().isEmpty())
        } finally {
            plain.closeAll()
        }
    }

    /**
     * The asset-lock sidecars through the REAL native load path: a manager
     * over the Room handler attests bits 13, 14 and 18, and a reload hands
     * each stored row's operation UUID and identity recipient to Rust through
     * the `onLoadAssetLock*` trampolines, so the tracked-lock list reports
     * the recorded recipient — and an unbound top-up recording none as
     * unassigned. The list of unfinished locks crosses the same way. A
     * malformed trampoline (wrong width, wrong descriptor, a missing row read
     * as "none") fails the load or loses the recipient here.
     */
    @Test
    fun assetLockSidecarsRoundTripThroughAReload() = runBlocking {
        val walletId: ByteArray
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "sidecar-round-trip",
                createDefaultAccounts = true,
            ).walletId
            val capabilities = manager.persistenceCapabilities
            assertTrue(capabilities.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_OPERATION_IDS))
            assertTrue(capabilities.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_SHIELDED_RECIPIENTS))
            assertTrue(capabilities.contains(PlatformWalletPersistenceCapabilities.ASSET_LOCK_IDENTITY_RECIPIENTS))
        }

        val lockTxid = ByteArray(32) { 0x22 }
        val recipient = ByteArray(32) { 0x33 }
        fun row(vout: Int, identityRecipient: ByteArray?, operationId: ByteArray?) = AssetLockEntity(
            outPointHex = encodeOutPointHex(makeOutpoint(lockTxid, vout)),
            walletId = walletId,
            transactionBytes = MINIMAL_TRANSACTION,
            fundingTypeRaw = TrackedAssetLock.FundingType.IDENTITY_TOP_UP_NOT_BOUND.raw,
            identityIndexRaw = 0,
            amountDuffs = 100_000,
            statusRaw = TrackedAssetLock.Status.BROADCAST.raw,
            operationId = operationId,
            identityRecipientId = identityRecipient,
        )
        db.assetLockDao().upsert(row(0, recipient, ByteArray(16) { 0x44 }))
        db.assetLockDao().upsert(row(1, null, null))

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val locks = reloaded.trackedIdentityRecoveryAssetLocks(walletId)
                .filter { it.outpointTxid.contentEquals(lockTxid) }
                .sortedBy { it.outpointVout }
            assertEquals(listOf(0, 1), locks.map { it.outpointVout })
            assertTrue(recipient.contentEquals(locks[0].identityRecipient))
            assertEquals(false, locks[0].identityRecipientUnassigned)
            assertNull(locks[1].identityRecipient)
            assertTrue(locks[1].identityRecipientUnassigned)

            // Both are unfinished, each with the step Rust names for it. No
            // refusal has named them, so there is nothing to agree to yet.
            val wallet = requireNotNull(reloaded.wallet(forWalletId = walletId))
            val unfinished = wallet.unfinishedAssetLocks()
            assertEquals(
                listOf(
                    UnfinishedAssetLock.Action.TopUpIdentity(recipient),
                    UnfinishedAssetLock.Action.AssignRecipient,
                ),
                unfinished.map { it.action },
            )
            assertEquals(listOf(0, 1), unfinished.map { it.outPoint.vout })
            assertTrue(unfinished.all { it.outPoint.txid.contentEquals(lockTxid) })
            assertEquals(listOf(100_000L, 100_000L), unfinished.map { it.amountDuffs })
            val refused = runCatching { wallet.acknowledgeUnfinishedAssetLock(unfinished[0].outPoint) }.exceptionOrNull()
            assertTrue("$refused", refused is DashSdkError.PlatformWallet.AssetLockNotTracked)
            assertTrue(wallet.unfinishedAssetLocks().none { it.acknowledged })
        }
    }

    /**
     * Tracked masternodes through the REAL native store and load: tracking
     * one writes its row (no synced masternode list is needed, the record
     * then has no list entry), a manager built later on the same store
     * tracks it still with its label, a rename and a second masternode are
     * stored as the whole set, and untracking removes the row.
     */
    @Test
    fun trackedMasternodesRoundTripThroughAReload() = runBlocking {
        val first = ByteArray(32) { 0x61 }
        val second = ByteArray(32) { 0x62 }
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            assertTrue(manager.trackedMasternodesAreDurable)
            assertTrue(manager.trackedMasternodes().isEmpty())

            val record = manager.trackMasternode(first, label = "first node")
            assertTrue(first.contentEquals(record.proTxHash))
            assertEquals(MasternodeSource.TRACKED, record.source)
            assertEquals("first node", record.label)

            val row = db.trackedMasternodeDao().byNetwork(Network.TESTNET.ffiValue).single()
            assertTrue(first.contentEquals(row.proTxHash))
            assertEquals("first node", row.label)
            assertTrue("the snapshot is Rust's document", row.snapshotJson.startsWith("{"))
            // Nothing is filed under another network.
            assertTrue(db.trackedMasternodeDao().byNetwork(Network.MAINNET.ffiValue).isEmpty())
        }

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val restored = reloaded.trackedMasternodes().single()
            assertTrue(first.contentEquals(restored.proTxHash))
            assertEquals("first node", restored.label)

            reloaded.setTrackedMasternodeLabel(first, "renamed")
            reloaded.trackMasternode(second)
            val rows = db.trackedMasternodeDao().byNetwork(Network.TESTNET.ffiValue)
            assertEquals(listOf("renamed", null), rows.map { it.label })

            assertTrue(reloaded.untrackMasternode(first))
            assertEquals(false, reloaded.untrackMasternode(first))
            val left = db.trackedMasternodeDao().byNetwork(Network.TESTNET.ffiValue).single()
            assertTrue(second.contentEquals(left.proTxHash))
        }

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { last ->
            last.loadPersistedWallets()
            assertTrue(second.contentEquals(last.trackedMasternodes().single().proTxHash))
        }
    }

    /**
     * The recipients of an external Platform-address funding through the REAL
     * native load path: a reload hands the stored record to Rust, which names
     * the payee and the remainder it holds, a 21- and a 33-byte address
     * alike, and flags the lock. A lock without a record names none. A row
     * the store cannot hand back fails the load instead of restoring the
     * wallet without that payment.
     */
    @Test
    fun platformAddressRecipientsRoundTripThroughAReload() = runBlocking {
        val walletId: ByteArray
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "recipients-round-trip",
                createDefaultAccounts = true,
            ).walletId
            assertTrue(
                manager.persistenceCapabilities.contains(
                    PlatformWalletPersistenceCapabilities.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS,
                ),
            )
        }

        val lockTxid = ByteArray(32) { 0x55 }
        val remainder = byteArrayOf(0x00) + ByteArray(20) { 0x11 }
        val payee = byteArrayOf(0x02) + ByteArray(32) { 0x22 }
        // `PlatformAddressRecipients::to_bytes`: the format byte, a u16 count,
        // then each address, its amount flag and, after 1, its credits.
        val record = byteArrayOf(1, 0, 2) + remainder + 0 + payee + 1 +
            ByteBuffer.allocate(8).putLong(700).array()
        fun row(vout: Int, recipients: ByteArray?) = AssetLockEntity(
            outPointHex = encodeOutPointHex(makeOutpoint(lockTxid, vout)),
            walletId = walletId,
            transactionBytes = MINIMAL_TRANSACTION,
            fundingTypeRaw = 4,
            identityIndexRaw = 0,
            amountDuffs = 100_000,
            statusRaw = 1,
            platformAddressRecipients = recipients,
        )
        db.assetLockDao().upsert(row(0, record))
        db.assetLockDao().upsert(row(1, null))
        db.assetLockDao().upsert(row(3, record).copy(statusRaw = 7))

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val wallet = requireNotNull(reloaded.wallet(forWalletId = walletId))
            assertEquals(
                listOf(
                    PlatformAddressDestinationFunding(PlatformAddressDestination(remainder), null),
                    PlatformAddressDestinationFunding(PlatformAddressDestination(payee), 700),
                ),
                wallet.assetLockPlatformAddressRecipients(lockTxid, 0),
            )
            assertNull(wallet.assetLockPlatformAddressRecipients(lockTxid, 1))
            assertNull("an untracked lock", wallet.assetLockPlatformAddressRecipients(lockTxid, 2))
            // A refunded lock comes back final, with the recipients it did not
            // pay. The network is never asked about any of these locks.
            val unpaid = requireNotNull(wallet.assetLockPlatformAddressRecipients(lockTxid, 3))
            assertEquals(2, unpaid.size)
            suspend fun checkFailure(vout: Int) =
                runCatching { wallet.externalFundingIsUnpayable(lockTxid, vout) }.exceptionOrNull()
            suspend fun refundFailure(vout: Int) = runCatching {
                wallet.refundUnpayableExternalFunding(
                    lockTxid, vout, unpaid, reloaded.signerHandle, reloaded.mnemonicResolverHandle,
                )
            }.exceptionOrNull()
            for (failure in listOf(checkFailure(3), refundFailure(3))) {
                assertTrue("$failure", failure is DashSdkError.PlatformWallet.AssetLockAlreadyConsumed)
            }
            for (failure in listOf(checkFailure(2), refundFailure(2))) {
                assertTrue("$failure", failure is DashSdkError.PlatformWallet.AssetLockNotTracked)
            }
            assertTrue("records no recipients", checkFailure(1) is DashSdkError)
            assertEquals(
                mapOf(0L to true, 1L to false, 3L to true),
                reloaded.trackedAssetLocksSnapshot(walletId)
                    .filter { it.outpointTxid.contentEquals(lockTxid) }
                    .associate { it.outpointVout to it.hasPlatformAddressRecipients },
            )
        }

        db.assetLockDao().upsert(row(0, record).copy(transactionBytes = ByteArray(0)))
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            assertTrue(runCatching { reloaded.loadPersistedWallets() }.isFailure)
        }
    }

    /**
     * DashPay persist→wipe→restore→re-read round-trip through the REAL
     * native marshaling (the staging/seal/free pipeline in
     * `rs-unified-sdk-jni/src/persistence.rs` that JVM/Robolectric tests
     * can never reach): inject payment / contact-profile / ignored-sender
     * rows into Room in the shape the persist paths land them, reload
     * the wallet on a fresh manager (the load path marshals the rows into
     * Rust wallet state), then read them back out through the DashPay FFI
     * getters and assert field equality. Wrong lengths / nulls /
     * double-frees in the restore marshaling fail here, not at UAT.
     *
     * A third reload leg covers the tombstone consequence: a tombstoned
     * (deleted) profile row must restore as an ABSENT cache entry — and
     * exercises the empty-contact-profile-array marshaling path.
     *
     * Of the K1 getters, `searchDpnsNames` is deliberately untested here:
     * it is a live network query and belongs to the `-Ptestnet=true`
     * tier.
     */
    @Test
    fun dashPayRestoreRoundTripsPaymentsContactProfilesAndSyncState() = runBlocking {
        val walletId: ByteArray
        val identityId = ByteArray(32) { 42 }
        val contactId = ByteArray(32) { 43 }
        val mutedId = ByteArray(32) { 44 }
        val txid = "ab".repeat(32)

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "dashpay-round-trip",
                createDefaultAccounts = true,
            ).walletId

            // Fixture rows, shaped exactly as the persist paths land them:
            // an identity owned by the wallet, one payment (Sent + memo —
            // the class the reconcile sweep can NOT re-derive), one cached
            // contact profile, one ignored sender.
            db.identityDao().upsert(
                org.dashfoundation.dashsdk.persistence.entities.IdentityEntity(
                    identityId = identityId,
                    balance = 1_000,
                    revision = 1,
                    networkRaw = Network.TESTNET.ffiValue,
                    walletId = walletId,
                    identityIndex = 0,
                ),
            )
            // Owned names ride the restore row as strings of their own.
            for (label in listOf("alice", "bob")) {
                db.dpnsNameDao().upsert(
                    org.dashfoundation.dashsdk.persistence.entities.DpnsNameEntity(
                        networkRaw = Network.TESTNET.ffiValue,
                        label = label,
                        normalizedLabel = label,
                        identityId = identityId,
                    ),
                )
            }
            db.dashpayDao().upsertPayments(
                listOf(
                    org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity(
                        networkRaw = Network.TESTNET.ffiValue,
                        ownerIdentityId = identityId,
                        counterpartyIdentityId = contactId,
                        amountDuffs = 777_000,
                        directionRaw = 0, // Sent
                        statusRaw = 1, // Confirmed
                        txid = txid,
                        memo = "round trip",
                    ),
                ),
            )
            db.dashpayDao().upsertContactProfile(
                org.dashfoundation.dashsdk.persistence.entities.DashpayContactProfileEntity(
                    networkRaw = Network.TESTNET.ffiValue,
                    ownerIdentityId = identityId,
                    contactIdentityId = contactId,
                    displayName = "Bob",
                    publicMessage = "yo",
                    avatarUrl = "https://x/bob.png",
                    avatarHash = ByteArray(32) { 23 },
                    avatarFingerprint = null,
                    checkedAtMs = 1_700_000_111_000,
                    // A P2PKH Core address in storage form restores; a
                    // shielded value that is not an Orchard address is
                    // dropped by the wallet at restore.
                    corePaymentAddress = byteArrayOf(0x00) + ByteArray(20) { 0x22 },
                    // pk_d of all 0xff is not a canonical Pallas point.
                    shieldedAddress = ByteArray(43) { 0xff.toByte() },
                ),
            )
            // The identity's own profile, with a post-quantum Platform address.
            db.dashpayDao().upsertProfile(
                org.dashfoundation.dashsdk.persistence.entities.DashpayProfileEntity(
                    networkRaw = Network.TESTNET.ffiValue,
                    identityId = identityId,
                    displayName = "Alice",
                    platformPaymentAddress = byteArrayOf(0x02) + ByteArray(32) { 0x5A },
                ),
            )
            db.dashpayDao().upsertIgnoredSender(
                org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity(
                    networkRaw = Network.TESTNET.ffiValue,
                    ownerIdentityId = identityId,
                    ignoredSenderId = mutedId,
                ),
            )
        }

        // Fresh manager: the load path drives the JNI restore marshaling
        // (build → seal → Rust restore folds → free) for real.
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val managed = reloaded.wallet(forWalletId = walletId)
            assertNotNull("wallet restored", managed)

            val paymentsJson = managed!!.dashpay.payments(identityId)
            assertNotNull("payments restored into Rust state", paymentsJson)
            val payments = org.json.JSONArray(paymentsJson!!)
            assertEquals(1, payments.length())
            val payment = payments.getJSONObject(0)
            assertEquals(txid, payment.getString("txid"))
            assertEquals(contactId.joinToString("") { "%02x".format(it) }, payment.getString("counterpartyId"))
            assertEquals(777_000L, payment.getLong("amountDuffs"))
            assertEquals(0, payment.getInt("direction"))
            assertEquals(1, payment.getInt("status"))
            assertEquals("round trip", payment.getString("memo"))

            val profileJson = managed.dashpay.getContactProfile(identityId, contactId)
            assertNotNull("contact profile restored into Rust cache", profileJson)
            val profile = org.json.JSONObject(profileJson!!)
            assertEquals("Bob", profile.getString("displayName"))
            assertEquals("yo", profile.getString("publicMessage"))
            assertEquals("https://x/bob.png", profile.getString("avatarUrl"))
            assertEquals("17".repeat(32), profile.getString("avatarHash")) // 23 = 0x17
            assertTrue("fingerprint stays absent", !profile.has("avatarFingerprint"))
            assertEquals(
                "Core payment address restored into Rust cache",
                "00" + "22".repeat(20),
                profile.getString("corePaymentAddress"),
            )
            assertTrue("no Platform address stored", !profile.has("platformPaymentAddress"))
            assertTrue("invalid shielded bytes dropped at restore", !profile.has("shieldedAddress"))

            val ownJson = managed.dashpay.getProfile(identityId)
            assertNotNull("own profile restored into Rust state", ownJson)
            val own = org.json.JSONObject(ownJson!!)
            assertEquals("Alice", own.getString("displayName"))
            assertEquals("02" + "5a".repeat(32), own.getString("platformPaymentAddress"))
            assertTrue("no avatar stored", !own.has("avatarUrl"))

            val stateJson = managed.dashpay.syncState(identityId)
            assertNotNull("sync state readable", stateJson)
            val state = org.json.JSONObject(stateJson!!)
            assertEquals(1, state.getInt("dashpayPayments"))
            assertEquals(1, state.getInt("contactProfiles"))
            assertEquals(1, state.getInt("presentContactProfiles"))
            assertEquals(1, state.getInt("ignoredSenders"))

            // Per-account balance snapshot: exercises the
            // AccountBalanceEntryFFI array marshal/free path offline — the
            // freshly-created wallet has default accounts, all zero-balance.
            val balancesJson = reloaded.accountBalances(walletId)
            assertNotNull("account balances readable", balancesJson)
            val balances = org.json.JSONArray(balancesJson!!)
            assertTrue("default accounts present", balances.length() > 0)
            for (i in 0 until balances.length()) {
                val account = balances.getJSONObject(i)
                assertEquals(0L, account.getLong("confirmed"))
                assertEquals(64, account.getString("userIdentityId").length)
            }
        }

        // ── Third reload: a tombstoned (deleted) profile row restores as
        // an ABSENT cache entry, and the empty contact-profile array takes
        // the null/0 marshaling path.
        db.dashpayDao().deleteContactProfile(
            Network.TESTNET.ffiValue,
            identityId,
            contactId,
        )
        db.dashpayDao().deleteProfile(Network.TESTNET.ffiValue, identityId)
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { third ->
            third.loadPersistedWallets()
            val managed = third.wallet(forWalletId = walletId)
            assertNotNull(managed)
            assertNull(
                "tombstoned profile must not resurrect",
                managed!!.dashpay.getContactProfile(identityId, contactId),
            )
            assertNull("removed own profile must not come back", managed.dashpay.getProfile(identityId))
            val state = org.json.JSONObject(managed.dashpay.syncState(identityId)!!)
            assertEquals(0, state.getInt("contactProfiles"))
            // The other stores are unaffected by the profile tombstone.
            assertEquals(1, state.getInt("dashpayPayments"))
            assertEquals(1, state.getInt("ignoredSenders"))
        }
    }

    /**
     * A key stored as disabled is disabled in the wallet after a restart, and an active one is
     * not (dashpay/platform#7879). The wallet answers from the identity it restored, asking the
     * network nothing: raising the limits of a disabled key is refused for that reason, and of
     * the active key, which has none, for another.
     */
    @Test
    fun aDisabledIdentityKeyIsStillDisabledAfterAReload() = runBlocking {
        val identityId = ByteArray(32) { 42 }
        val walletId: ByteArray
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletId = manager.createWallet(mnemonic = testMnemonic, name = "disabled-key").walletId
            db.identityDao().upsert(
                org.dashfoundation.dashsdk.persistence.entities.IdentityEntity(
                    identityId = identityId,
                    balance = 1_000,
                    revision = 1,
                    networkRaw = Network.TESTNET.ffiValue,
                    walletId = walletId,
                    identityIndex = 0,
                ),
            )
            for ((keyId, disabledAt) in listOf(1 to 1_700_000_000_000L, 2 to null)) {
                db.publicKeyDao().insert(
                    org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity(
                        keyId = keyId,
                        purpose = "0", // AUTHENTICATION
                        securityLevel = "2", // HIGH
                        keyType = "0", // ECDSA_SECP256K1
                        disabledAt = disabledAt,
                        publicKeyData = byteArrayOf(2) + ByteArray(32) { keyId.toByte() },
                        identityId = identityId.toBase58String(),
                        identityIdData = identityId,
                    ),
                )
            }
        }

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val handle = reloaded.wallet(forWalletId = walletId)!!.handle
            suspend fun refusal(keyId: Int): String = try {
                reloaded.identityUpdates.previewKeyLimitsUpdate(handle, identityId, keyId)
                "none"
            } catch (e: DashSdkError) {
                e.message.orEmpty()
            }
            assertTrue(refusal(1), refusal(1).contains("key 1 is disabled"))
            assertTrue(refusal(2), refusal(2).contains("key 2 has no budget and no expiry"))
        }
    }

    /**
     * A persisted payment without a memo restores with the memo absent: the
     * optional-field reader keeps a Java null as "no value".
     */
    @Test
    fun aPaymentWithoutAMemoRestoresWithTheMemoAbsent() = runBlocking {
        val identityId = ByteArray(32) { 42 }
        val walletId = createWalletWithPersistedPayment(identityId, memo = null)

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            val managed = reloaded.wallet(forWalletId = walletId)
            assertNotNull("wallet restored", managed)
            val payments = org.json.JSONArray(managed!!.dashpay.payments(identityId)!!)
            assertEquals(1, payments.length())
            assertTrue("memo stays absent", !payments.getJSONObject(0).has("memo"))
        }
    }

    /**
     * A persisted memo containing U+0000 cannot cross as a C string. The load
     * must fail rather than restore the payment with its memo dropped, and no
     * wallet may be published from the failed load.
     */
    @Test
    fun aPaymentMemoWithANulFailsTheLoadInsteadOfDroppingTheMemo() = runBlocking {
        val identityId = ByteArray(32) { 42 }
        val walletId = createWalletWithPersistedPayment(identityId, memo = "pay\u0000rent")

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            val failure = runCatching { reloaded.loadPersistedWallets() }.exceptionOrNull()
            assertTrue(
                "load must fail with a DashSdkError, got $failure",
                failure is org.dashfoundation.dashsdk.errors.DashSdkError,
            )
            assertTrue("no wallet published", reloaded.wallets.value.isEmpty())
            assertNull(reloaded.wallet(forWalletId = walletId))
        }
    }

    /**
     * Create a wallet that owns one identity and persist one Sent payment
     * row for it with [memo], shaped as the persist path lands it.
     */
    private suspend fun createWalletWithPersistedPayment(
        identityId: ByteArray,
        memo: String?,
    ): ByteArray = PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
        val walletId = manager.createWallet(
            mnemonic = testMnemonic,
            name = "memo-restore",
            createDefaultAccounts = true,
        ).walletId
        db.identityDao().upsert(
            org.dashfoundation.dashsdk.persistence.entities.IdentityEntity(
                identityId = identityId,
                balance = 1_000,
                revision = 1,
                networkRaw = Network.TESTNET.ffiValue,
                walletId = walletId,
                identityIndex = 0,
            ),
        )
        db.dashpayDao().upsertPayments(
            listOf(
                org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity(
                    networkRaw = Network.TESTNET.ffiValue,
                    ownerIdentityId = identityId,
                    counterpartyIdentityId = ByteArray(32) { 43 },
                    amountDuffs = 1_000,
                    directionRaw = 0, // Sent
                    statusRaw = 1, // Confirmed
                    txid = "cd".repeat(32),
                    memo = memo,
                ),
            ),
        )
        walletId
    }

    /**
     * Create, bind, reload and bind again with a shielded store configured,
     * through JNI and the Room persistence callbacks. With a store
     * configured, each of these calls restores the wallet's private
     * payments, and the native library runs that work on its own
     * big-stack thread: polled on the `Dispatchers.IO` thread that made the
     * call, a wallet create overflowed its stack in a dev-profile library
     * (dashpay/platform#6020 item 5). The persistence callbacks of these
     * calls arrive on that native thread, attached to the JVM for the call.
     *
     * Offline: nothing here contacts the network.
     */
    @Test
    fun walletCreateBindAndReloadRoundTripWithShieldedStore() = runBlocking {
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val storeDir = File(context.cacheDir, "shielded-round-trip-${System.nanoTime()}")
        assertTrue(storeDir.mkdirs())
        val storePath = File(storeDir, "shielded.sqlite").absolutePath
        try {
            val walletId: ByteArray
            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
                manager.configureShielded(storePath)
                walletId = manager.createWallet(
                    mnemonic = testMnemonic,
                    name = "shielded-round-trip",
                    createDefaultAccounts = true,
                ).walletId
                assertNotNull("wallet row persisted", db.walletDao().getByWalletId(walletId))
                manager.bindShielded(walletId, listOf(0))
            }

            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
                reloaded.configureShielded(storePath)
                val restored = reloaded.loadPersistedWallets()
                assertTrue("at least one wallet restored", restored.isNotEmpty())
                assertNotNull(reloaded.wallet(forWalletId = walletId))
                reloaded.bindShielded(walletId, listOf(0))
            }
        } finally {
            storeDir.deleteRecursively()
        }
    }

    /**
     * A resync goes through JNI and leaves the wallets as they were: both stay
     * bound with their own accounts, the one it was called for and the one that
     * shares its shielded scan. Starts no sync loop.
     */
    @Test
    fun resyncKeepsEveryWalletAndItsShieldedAccounts() = runBlocking {
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val storeDir = File(context.cacheDir, "resync-${System.nanoTime()}")
        assertTrue(storeDir.mkdirs())
        try {
            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
                manager.configureShielded(File(storeDir, "shielded.sqlite").absolutePath)
                val accounts = mapOf(testMnemonic to listOf(0), otherTestMnemonic to listOf(1, 2))
                val wallets = accounts.map { (mnemonic, bound) ->
                    val walletId = manager.createWallet(
                        mnemonic = mnemonic,
                        name = "resync",
                        createDefaultAccounts = true,
                    ).walletId
                    manager.bindShielded(walletId, bound)
                    walletId to bound
                }

                manager.resyncWallet(wallets.first().first)

                for ((walletId, bound) in wallets) {
                    val state = withTimeout(stateWaitMs) {
                        manager.shieldedBalances.first {
                            it[shieldedBalanceKey(walletId)]?.state is ShieldedLocalBalanceState.Ready
                        }
                    }.getValue(shieldedBalanceKey(walletId)).state as ShieldedLocalBalanceState.Ready
                    assertEquals(bound.toSet(), state.snapshot.accounts.keys)
                    assertNotNull("the wallet row stays", db.walletDao().getByWalletId(walletId))
                }
                assertTrue(
                    "an unknown wallet is refused",
                    runCatching { manager.resyncWallet(ByteArray(32)) }.isFailure,
                )
            }
        } finally {
            storeDir.deleteRecursively()
        }
    }

    /**
     * A Core to shielded "Max" (a wallet drain) across a restart, offline.
     *
     * The first manager shows the read paths on a fresh wallet: the preview
     * reports nothing to shield, and the status of an operation id nobody
     * stored is "not sent". That status is a DURABLE read, so it only
     * succeeds when the persistence bridge attests everything a drain
     * requires, the asset-lock operation ids included; without the two
     * operation-id slots Rust refuses it.
     *
     * Then a drain's asset lock is put in the store, as the persistence
     * callbacks leave it once a drain has built one, and a NEW manager is
     * created over the same database: the process restart. Rust finds the
     * lock again by its operation id, which it can only do through
     * `onLoadAssetLockOperationId`, and reports it pending with its exact
     * outpoint, the one thing a resume may spend. A second Max under a new
     * id is refused while that one is unfinished, and nothing is sent.
     *
     * Not covered here: a drain that builds and sends a lock, which needs
     * funds and a network (TEST_PLAN SH-18 to SH-20).
     */
    @Test
    fun walletDrainIsFoundByItsOperationIdAfterARestartAndASecondOneIsRefused() = runBlocking {
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val storeDir = File(context.cacheDir, "wallet-drain-round-trip-${System.nanoTime()}")
        assertTrue(storeDir.mkdirs())
        val storePath = File(storeDir, "shielded.sqlite").absolutePath
        val operationId = java.util.UUID.fromString("00112233-4455-6677-8899-aabbccddeeff")
        val lockOutPoint = org.dashfoundation.dashsdk.persistence.makeOutpoint(ByteArray(32) { 3 }, 0)
        try {
            val walletId: ByteArray
            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
                manager.configureShielded(storePath)
                walletId = manager.createWallet(
                    mnemonic = testMnemonic,
                    name = "wallet-drain-round-trip",
                    createDefaultAccounts = true,
                ).walletId
                manager.bindShielded(walletId, listOf(0))

                val preview = manager.shieldedWalletDrainPreview(walletId)
                assertEquals(WalletDrainPreview.Status.InsufficientFunds, preview.status)
                assertEquals(0L, preview.candidateInputCount)
                assertEquals(0L, preview.candidateBalanceDuffs)
                assertNull(preview.estimatedRecipientCredits)
                assertTrue(preview.poolFeeCredits > 0)

                val unknown = manager.shieldedWalletDrainStatus(walletId, operationId)
                assertEquals(WalletDrainOutcome.State.NotSent, unknown.state)
                assertNull(unknown.outpoint)
            }

            // What the callbacks store for a drain's lock: a shielded top-up
            // (5), already broadcast (1), with its operation id.
            val lockTransaction = decodableLockTransaction()
            db.assetLockDao().upsert(
                org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity(
                    outPointHex = org.dashfoundation.dashsdk.persistence.encodeOutPointHex(lockOutPoint),
                    walletId = walletId,
                    transactionBytes = lockTransaction,
                    fundingTypeRaw = 5,
                    identityIndexRaw = 0,
                    accountIndexRaw = 0,
                    amountDuffs = 100_000,
                    statusRaw = 1,
                    operationId = operationId.toWalletDrainOperationIdBytes(),
                ),
            )

            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
                reloaded.configureShielded(storePath)
                assertTrue(reloaded.loadPersistedWallets().isNotEmpty())
                reloaded.bindShielded(walletId, listOf(0))

                val found = reloaded.shieldedWalletDrainStatus(walletId, operationId)
                assertEquals(WalletDrainOutcome.State.Pending, found.state)
                assertEquals(
                    "the exact asset lock, by the id stored with it",
                    WalletDrainOutpoint(ByteArray(32) { 3 }, 0),
                    found.outpoint,
                )
                assertNull(found.error)

                // Another id still reads as not sent: the lock is found by
                // its own id, not by being the wallet's only lock.
                val otherId = java.util.UUID.fromString("ffeeddcc-bbaa-9988-7766-554433221100")
                val other = reloaded.shieldedWalletDrainStatus(walletId, otherId)
                assertEquals(WalletDrainOutcome.State.NotSent, other.state)
                assertNull(other.outpoint)

                // A second Max while the first is unfinished: refused by
                // Rust, with nothing sent under the new id.
                val recipient = reloaded.shieldedDefaultAddress(walletId)
                assertNotNull("the bound wallet has a shielded address", recipient)
                val refused = reloaded.shieldedFundFromWalletDrain(
                    walletId = walletId,
                    operationId = otherId,
                    recipientRaw43 = recipient!!,
                )
                assertEquals(WalletDrainOutcome.State.NotSent, refused.state)
                assertNull(refused.outpoint)
                assertNotNull("the refusal is returned beside the outcome", refused.error)
                assertTrue(
                    "Rust names the unfinished drain: ${refused.error?.message}",
                    refused.error!!.message.orEmpty().contains("another wallet drain is pending"),
                )
                assertEquals(
                    "and it stays not sent afterwards",
                    WalletDrainOutcome.State.NotSent,
                    reloaded.shieldedWalletDrainStatus(walletId, otherId).state,
                )
                assertEquals(
                    "the first one is untouched",
                    WalletDrainOutcome.State.Pending,
                    reloaded.shieldedWalletDrainStatus(walletId, operationId).state,
                )
            }
        } finally {
            storeDir.deleteRecursively()
        }
    }

    /**
     * The shielded recipient recorded on an asset lock across a restart,
     * offline, through the real JNI load path.
     *
     * A Core to shielded funding's lock is put in the store with the
     * recipient it was built to pay, as the persistence callbacks leave it.
     * A NEW manager over the same database restores the wallet, which hands
     * Rust that recipient only through `onLoadAssetLockShieldedRecipient`.
     * A resume naming another valid Orchard address is then refused with
     * `AssetLockRecipientMismatch`. Rust decides that before any funding
     * resolution, so nothing waits for a proof or reaches the network. A
     * trampoline that dropped the recipient would let the resume through
     * to funding instead.
     *
     * Not covered here: a resume to the recorded recipient, which needs
     * funds and a network.
     */
    @Test
    fun aResumeAfterARestartIsRefusedForAnotherRecipientThanTheLockRecorded() = runBlocking {
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val storeDir = File(context.cacheDir, "shielded-recipient-round-trip-${System.nanoTime()}")
        assertTrue(storeDir.mkdirs())
        val storePath = File(storeDir, "shielded.sqlite").absolutePath
        val lockTxid = ByteArray(32) { 4 }
        val lockOutPoint = org.dashfoundation.dashsdk.persistence.makeOutpoint(lockTxid, 0)
        try {
            val walletId: ByteArray
            val recorded: ByteArray
            val other: ByteArray
            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
                manager.configureShielded(storePath)
                walletId = manager.createWallet(
                    mnemonic = testMnemonic,
                    name = "shielded-recipient-round-trip",
                    createDefaultAccounts = true,
                ).walletId
                manager.bindShielded(walletId, listOf(0))
                // A second wallet only provides another valid Orchard address.
                val otherWalletId = manager.createWallet(
                    mnemonic = "legal winner thank year wave sausage worth useful legal winner " +
                        "thank yellow",
                    name = "another-recipient",
                    createDefaultAccounts = true,
                ).walletId
                manager.bindShielded(otherWalletId, listOf(0))
                recorded = checkNotNull(manager.shieldedDefaultAddress(walletId)) {
                    "the bound wallet has a shielded address"
                }
                other = checkNotNull(manager.shieldedDefaultAddress(otherWalletId)) {
                    "the other bound wallet has a shielded address"
                }
            }
            assertTrue("two different recipients", !recorded.contentEquals(other))

            // A shielded top-up (5), broadcast (1), with the recipient it
            // was built to pay.
            db.assetLockDao().upsert(
                org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity(
                    outPointHex = org.dashfoundation.dashsdk.persistence.encodeOutPointHex(lockOutPoint),
                    walletId = walletId,
                    transactionBytes = decodableLockTransaction(),
                    fundingTypeRaw = 5,
                    identityIndexRaw = 0,
                    accountIndexRaw = 0,
                    amountDuffs = 100_000,
                    statusRaw = 1,
                    shieldedRecipientRaw43 = recorded,
                ),
            )

            PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
                reloaded.configureShielded(storePath)
                assertTrue(reloaded.loadPersistedWallets().isNotEmpty())
                reloaded.bindShielded(walletId, listOf(0))

                val refused = runCatching {
                    reloaded.shieldedResumeFundFromAssetLock(
                        walletId = walletId,
                        outPointTxid = lockTxid,
                        outPointVout = 0,
                        recipientRaw43 = other,
                    )
                }.exceptionOrNull()
                assertTrue(
                    "a resume to another recipient is refused as a mismatch: $refused",
                    refused is org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet
                        .AssetLockRecipientMismatch,
                )
                // The exact bytes were restored, not merely some 43 bytes
                // other than the requested address: Rust names the recipient
                // it holds for the lock ("was built to pay shielded recipient
                // <hex>").
                val recordedHex = recorded.joinToString("") { "%02x".format(it) }
                assertTrue(
                    "the refusal names the recorded recipient: ${refused?.message}",
                    refused?.message.orEmpty().contains("shielded recipient $recordedHex"),
                )
            }
        } finally {
            storeDir.deleteRecursively()
        }
    }

    /**
     * The per-wallet accounting slots through the REAL native load path
     * (dashpay/platform#7352). The store is what an app that kept only the
     * shared row left behind: wallet A paid wallet B 0.01 DASH, and the
     * shared row holds B's values. At the next load Rust reads each wallet's
     * history through `onLoadCoreHistoryForAccounting`, computes that
     * wallet's side and writes it through `onPersistTransactionAccounting`
     * and `onPersistCoreHistoryAccounted`. A dropped slot, a drifted
     * descriptor or a mis-packed column leaves a side unknown or wrong here.
     */
    @Test
    fun theLoadBackfillGivesEachWalletItsOwnSideOfAPayment() = runBlocking {
        val walletA: ByteArray
        val walletB: ByteArray
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletA = manager.createWallet(testMnemonic, name = "payer", createDefaultAccounts = true).walletId
            walletB = manager.createWallet(otherTestMnemonic, name = "payee", createDefaultAccounts = true).walletId
        }
        val payer = receiveAddresses(walletA, 2)
        val payee = receiveAddresses(walletB, 1).single()

        // Someone else funds A; A pays B from that coin, with change.
        val funding = transaction(makeOutpoint(ByteArray(32) { 0x11 }, 0), listOf(payer[0] to 1_100_000L))
        val fundingTxid = txidOf(funding)
        val payment = transaction(
            makeOutpoint(fundingTxid, 0),
            listOf(payee to 1_000_000L, payer[1] to 77_400L),
        )
        val paymentTxid = txidOf(payment)
        for ((txid, body) in listOf(fundingTxid to funding, paymentTxid to payment)) {
            db.transactionDao().upsert(
                TransactionEntity(
                    txid = txid,
                    transactionData = body,
                    context = 2,
                    blockHeight = BLOCK_HEIGHT,
                    blockHash = ByteArray(32) { 0x22 },
                    transactionTypeKind = 0,
                    netAmount = 1_000_000,
                    direction = 0,
                    firstSeen = 1,
                ),
            )
        }
        seedCoin(walletA, fundingTxid, 0, 1_100_000, payer[0], spentBy = paymentTxid)
        seedCoin(walletB, paymentTxid, 0, 1_000_000, payee)
        seedCoin(walletA, paymentTxid, 1, 77_400, payer[1])
        suspend fun side(walletId: ByteArray): WalletTransaction =
            requireNotNull(db.transactionDao().observeWalletTransaction(walletId, paymentTxid).first())
        assertNull("no side is known before the load", side(walletA).netAmount)
        assertNull(side(walletB).netAmount)

        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { it.loadPersistedWallets() }

        val sent = side(walletA)
        assertEquals(-1_022_600L, sent.netAmount)
        assertEquals(WalletTransaction.DIRECTION_OUTGOING, sent.direction)
        assertEquals(22_600L, sent.fee)
        val received = side(walletB)
        assertEquals(1_000_000L, received.netAmount)
        assertEquals(WalletTransaction.DIRECTION_INCOMING, received.direction)
        assertNull("B did not fund it, so B cannot know the fee", received.fee)
        for (walletId in listOf(walletA, walletB)) {
            assertTrue(db.walletDao().getByWalletId(walletId)!!.transactionAccountingBackfilled)
        }
    }

    /** The first [count] BIP44 receive addresses stored for [walletId]. */
    private suspend fun receiveAddresses(walletId: ByteArray, count: Int): List<CoreAddressEntity> {
        val bip44 = db.accountDao().observeByWallet(walletId).first().single {
            it.accountType == 0 && it.standardTag == 0 && it.accountIndex == 0
        }
        return db.coreAddressDao().observeByAccount(bip44.id).first()
            .filter { it.poolTypeTag == 0 }
            .sortedBy { it.addressIndex }
            .take(count)
            .also { assertEquals(count, it.size) }
    }

    /** A confirmed coin row as the changeset callbacks leave it. */
    @Suppress("LongParameterList")
    private suspend fun seedCoin(
        walletId: ByteArray,
        txid: ByteArray,
        vout: Int,
        amount: Long,
        address: CoreAddressEntity,
        spentBy: ByteArray? = null,
    ) = db.txoDao().upsert(
        TxoEntity(
            outpoint = makeOutpoint(txid, vout),
            vout = vout,
            amount = amount,
            address = address.address,
            scriptPubKey = p2pkhScript(address.address),
            height = BLOCK_HEIGHT,
            isConfirmed = true,
            isSpent = spentBy != null,
            walletId = walletId,
            txid = txid,
            spendingTxid = spentBy,
            spendingInputIndex = spentBy?.let { 0 },
            accountId = address.accountId,
            coreAddressId = address.address,
        ),
    )

    /** A version 1 transaction, consensus encoded: one unsigned input, P2PKH outputs. */
    private fun transaction(input: ByteArray, outputs: List<Pair<CoreAddressEntity, Long>>): ByteArray =
        java.io.ByteArrayOutputStream().apply {
            write(byteArrayOf(1, 0, 0, 0)) // version, type
            write(1) // input count
            write(input) // previous txid and output index
            write(0) // script length
            write(ByteArray(4) { 0xFF.toByte() }) // sequence
            write(outputs.size)
            for ((address, amount) in outputs) {
                write(ByteArray(8) { i -> (amount ushr (8 * i)).toByte() })
                val script = p2pkhScript(address.address)
                write(script.size)
                write(script)
            }
            write(ByteArray(4)) // lock time
        }.toByteArray()

    /** Wire-order txid: the double SHA-256 of a classic transaction's bytes. */
    private fun txidOf(transaction: ByteArray): ByteArray {
        val sha = MessageDigest.getInstance("SHA-256")
        return sha.digest(sha.digest(transaction))
    }

    /** OP_DUP OP_HASH160 <hash of a base58check P2PKH address> OP_EQUALVERIFY OP_CHECKSIG. */
    private fun p2pkhScript(address: String): ByteArray {
        val alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
        val value = address.fold(java.math.BigInteger.ZERO) { sum, c ->
            sum.multiply(java.math.BigInteger.valueOf(58))
                .add(java.math.BigInteger.valueOf(alphabet.indexOf(c).toLong()))
        }
        // Version byte (140 on testnet), 20-byte hash, 4-byte checksum.
        val bytes = value.toByteArray().takeLast(25).toByteArray()
        return byteArrayOf(0x76, 0xA9.toByte(), 0x14) + bytes.copyOfRange(1, 21) +
            byteArrayOf(0x88.toByte(), 0xAC.toByte())
    }

    /**
     * An asset-lock transaction that only has to decode: version 3, type 0,
     * one input (an outpoint, an empty script, a sequence), one output (a
     * value, an empty script) and a lock time, consensus encoded.
     */
    private fun decodableLockTransaction(): ByteArray = java.io.ByteArrayOutputStream().apply {
        write(byteArrayOf(3, 0, 0, 0)) // version, type
        write(1) // input count
        write(ByteArray(32) { 0x11 }) // previous txid
        write(ByteArray(4)) // previous output index
        write(0) // script length
        write(ByteArray(4) { 0xFF.toByte() }) // sequence
        write(1) // output count
        write(ByteArray(8).also { it[0] = 0x10 }) // value
        write(0) // script length
        write(ByteArray(4)) // lock time
    }.toByteArray()

    /**
     * Credit verdicts through REAL JNI (dashpay/platform#4638), then reopen.
     *
     * The JVM `PlatformWalletPersistenceHandlerTest` restart tests hand the
     * handler its verdicts directly, so they stay green if the native side
     * drops or mis-packs one. This round goes through
     * [VerdictRoundTestHook.nativeDeliverUtxoCreditVerdictRound]: Rust
     * builds the verdicts out of a `CoreChangeSet`, `FFIPersister::store`
     * fires the verdict slot before the changeset, the JNI trampolines pack
     * the 36-byte outpoints, codes and heights and the round's
     * `utxos_added`, and the Kotlin handler stages and commits the rows. A
     * fresh manager then restores from Room, and the engine's balance must
     * count the credited coin only. Skipped when the native library was
     * built without the `test-hooks` cargo feature
     * (`./build_android.sh --test-hooks`), which is the only build with
     * that hook, unless the run passes `-PrequireTestHooks=true` (as CI
     * does): then a missing hook fails the test.
     *
     * Fixture, all paying the wallet's own BIP44 receive addresses:
     *  - tx 1 vout 0, [CREDITED]: no verdict, so it is restored.
     *  - tx 1 vout 1, [BORN_SPENT]: observed spent, so its row is born spent.
     *  - tx 1 vout 2, [DOOMED]: doomed, so its row is born spent.
     *  - tx 2 vout 0, [HELD]: stored earlier and then marked spent with no
     *    spender link (a sweep hold). Re-delivered with an uncredited
     *    verdict, it must stay spent. Without the verdict, the re-delivery
     *    would clear the row and the coin would come back.
     *
     * What a native fault does here: a dropped verdict (any of the three)
     * restores that coin. A mis-packed outpoint (txid bytes or vout
     * encoding) matches no row, so all three come back. Verdicts shifted
     * by one output put a verdict on the credited coin. A code moved onto
     * the wrong entry puts the context-free uncredited code on a fresh
     * row, which is then stored unspent. A count or length mismatch fails
     * the round, and the hook throws. Each case changes the asserted
     * restore set; [droppedVerdictsRestoreThePhantomCoins] and
     * [verdictsShiftedByOneOutputChangeTheRestoreSet] check that it does.
     * Not covered: swapping the two born-spent codes, or the observed-spent
     * height, which the Kotlin handler only checks for length.
     */
    @Test
    fun creditVerdictRoundThroughJniRestoresOnlyCreditedCoins() = runBlocking {
        val outcome = deliverVerdictScenario(
            verdicts = byteArrayOf(
                CODE_CREDITED,
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_OBSERVED_SPENT,
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_DOOMED,
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_UNCREDITED,
            ),
        )

        // Room, as the handler committed it from the JNI-delivered round.
        assertEquals(
            "every fixture output has a row",
            setOf(CREDITED, BORN_SPENT, DOOMED, HELD),
            outcome.spentByAmount.keys,
        )
        assertEquals(false, outcome.spentByAmount[CREDITED])
        assertEquals("observed-spent verdict → born spent", true, outcome.spentByAmount[BORN_SPENT])
        assertEquals("doomed verdict → born spent", true, outcome.spentByAmount[DOOMED])
        assertEquals("uncredited verdict vetoes the clear", true, outcome.spentByAmount[HELD])
        assertTrue("a verdict never mints a spender link", outcome.unlinked)

        // The restore set the load callback hands Rust, and what the engine
        // actually holds after a fresh manager loaded it.
        assertEquals(listOf(CREDITED), outcome.restoredAmounts)
        assertEquals(CREDITED, outcome.reloadedEngineBalance)
    }

    /**
     * Control for [creditVerdictRoundThroughJniRestoresOnlyCreditedCoins]:
     * the same round with its verdicts dropped restores every coin. So that
     * test's assertions do catch a lost verdict, and its fixture is not
     * passing for an unrelated reason.
     */
    @Test
    fun droppedVerdictsRestoreThePhantomCoins() = runBlocking {
        val dropped = deliverVerdictScenario(
            verdicts = byteArrayOf(CODE_CREDITED, CODE_CREDITED, CODE_CREDITED, CODE_CREDITED),
        )
        assertEquals(
            listOf(CREDITED, BORN_SPENT, DOOMED, HELD),
            dropped.restoredAmounts,
        )
        assertEquals(CREDITED + BORN_SPENT + DOOMED + HELD, dropped.reloadedEngineBalance)
    }

    /**
     * Control for [creditVerdictRoundThroughJniRestoresOnlyCreditedCoins]:
     * verdicts shifted by one output (a vout mis-pack) give a different
     * restore set.
     */
    @Test
    fun verdictsShiftedByOneOutputChangeTheRestoreSet() = runBlocking {
        val shifted = deliverVerdictScenario(
            verdicts = byteArrayOf(
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_OBSERVED_SPENT,
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_DOOMED,
                PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_UNCREDITED,
                CODE_CREDITED,
            ),
        )
        // The credited coin is born spent, the uncredited code leaves a
        // fresh row unspent, and the held coin is cleared and comes back.
        assertEquals(listOf(DOOMED, HELD), shifted.restoredAmounts)
        assertEquals(DOOMED + HELD, shifted.reloadedEngineBalance)
    }

    private class VerdictOutcome(
        val spentByAmount: Map<Long, Boolean>,
        val unlinked: Boolean,
        val restoredAmounts: List<Long>,
        val reloadedEngineBalance: Long,
    )

    /**
     * Create the wallet, store [HELD] in a verdict-free round and mark it
     * spent with no link, deliver the four-output round with [verdicts]
     * (one per output, in the fixture order of the test KDoc) through the
     * JNI hook, then read the result back from Room, from the restore
     * callback and from a freshly loaded manager.
     */
    private suspend fun deliverVerdictScenario(verdicts: ByteArray): VerdictOutcome {
        val walletId: ByteArray
        val receive: List<String>
        PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { manager ->
            walletId = manager.createWallet(
                mnemonic = testMnemonic,
                name = "verdict-round-trip",
                createDefaultAccounts = true,
            ).walletId
            val bip44 = db.accountDao().observeByWallet(walletId).first().single {
                it.accountType == 0 && it.standardTag == 0 && it.accountIndex == 0
            }
            receive = db.coreAddressDao().observeByAccount(bip44.id).first()
                .filter { it.poolTypeTag == 0 }
                .sortedBy { it.addressIndex }
                .map { it.address }
                .take(4)
            assertEquals("four BIP44 receive addresses persisted", 4, receive.size)
        }

        PlatformWalletPersistenceHandler(db, network = Network.TESTNET).use { handler ->
            // Round 1: tx 2 alone, credited, so the HELD row exists. The
            // hook is only in a library built with the `test-hooks` cargo
            // feature: without it this first call is an UnsatisfiedLinkError,
            // which skips the test, or fails it when the run asked for the
            // hook (`-PrequireTestHooks=true`). Any other error still fails it.
            try {
                VerdictRoundTestHook.nativeDeliverUtxoCreditVerdictRound(
                    handler,
                    walletId,
                    txTags = intArrayOf(2),
                    addresses = arrayOf(receive[3]),
                    amounts = longArrayOf(HELD),
                    verdicts = byteArrayOf(CODE_CREDITED),
                    spentAtHeights = intArrayOf(0),
                    blockHeight = BLOCK_HEIGHT,
                )
            } catch (e: UnsatisfiedLinkError) {
                val required = InstrumentationRegistry.getArguments()
                    .getString("requireTestHooks")
                    ?.toBoolean() == true
                if (required) {
                    throw AssertionError(
                        "requireTestHooks is set but the library has no test hook; " +
                            "build with ./build_android.sh --test-hooks",
                        e,
                    )
                }
                throw AssumptionViolatedException(
                    "library built without the test-hooks feature; run ./build_android.sh --test-hooks",
                    e,
                )
            }
            val held = db.txoDao().observeByWallet(walletId).first().single { it.amount == HELD }
            assertEquals(false, held.isSpent)
            // A sweep hold: spent, no spender link.
            assertEquals(1, db.txoDao().markSpentByOutpoint(held.outpoint, java.util.Date()))

            // Round 2: tx 1 (three outputs) plus tx 2 again, with the verdicts.
            VerdictRoundTestHook.nativeDeliverUtxoCreditVerdictRound(
                handler,
                walletId,
                txTags = intArrayOf(1, 1, 1, 2),
                addresses = arrayOf(receive[0], receive[1], receive[2], receive[3]),
                amounts = longArrayOf(CREDITED, BORN_SPENT, DOOMED, HELD),
                verdicts = verdicts,
                spentAtHeights = IntArray(verdicts.size) { i ->
                    if (verdicts[i] ==
                        PlatformWalletPersistenceHandler.UTXO_CREDIT_VERDICT_OBSERVED_SPENT
                    ) {
                        BLOCK_HEIGHT - 1
                    } else {
                        0
                    }
                },
                blockHeight = BLOCK_HEIGHT,
            )
        }

        val rows = db.txoDao().observeByWallet(walletId).first()
        val restored = PlatformWalletPersistenceHandler(db, network = Network.TESTNET).use { handler ->
            handler.onLoadWalletList()
                .single { it.walletId.contentEquals(walletId) }
                .utxos
                .map { it.valueDuffs }
                .sorted()
        }
        val balance = PlatformWalletManager(sdk, Network.TESTNET, db, walletStorage).use { reloaded ->
            reloaded.loadPersistedWallets()
            assertNotNull(reloaded.wallet(forWalletId = walletId))
            val balances = org.json.JSONArray(requireNotNull(reloaded.accountBalances(walletId)))
            (0 until balances.length()).sumOf { i ->
                val account = balances.getJSONObject(i)
                account.getLong("confirmed") + account.getLong("unconfirmed") +
                    account.getLong("immature") + account.getLong("locked")
            }
        }
        return VerdictOutcome(
            spentByAmount = rows.associate { it.amount to it.isSpent },
            unlinked = rows.all { it.spendingTxid == null },
            restoredAmounts = restored,
            reloadedEngineBalance = balance,
        )
    }

    private companion object {
        /** No verdict: the engine credited the output. */
        const val CODE_CREDITED: Byte = 0

        // Distinct amounts identify each fixture output in every read-back,
        // and any subset of them sums to a distinct balance.
        const val CREDITED = 100_000L
        const val BORN_SPENT = 200_000L
        const val DOOMED = 400_000L
        const val HELD = 800_000L

        const val BLOCK_HEIGHT = 1_000
    }
}

/**
 * A consensus-decodable classic transaction (version 1, one input, one
 * OP_RETURN output, lock time 0): the load path decodes a tracked lock's
 * transaction and fails on bytes it cannot parse.
 */
private val MINIMAL_TRANSACTION: ByteArray = byteArrayOf(1, 0, 0, 0, 1) +
    ByteArray(32) { 0x11 } + byteArrayOf(0, 0, 0, 0, 0, -1, -1, -1, -1) +
    byteArrayOf(1) + byteArrayOf(-96, -122, 1, 0, 0, 0, 0, 0) + byteArrayOf(1, 0x6a) +
    byteArrayOf(0, 0, 0, 0)
