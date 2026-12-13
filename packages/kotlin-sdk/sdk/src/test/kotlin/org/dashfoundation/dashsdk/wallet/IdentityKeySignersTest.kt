package org.dashfoundation.dashsdk.wallet

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeSignerBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.DerivedKeyStoreResult
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.PrivateKeyDeriver
import org.dashfoundation.dashsdk.persistence.RoundTripKeystore
import org.dashfoundation.dashsdk.persistence.StoredTransactionInputs
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.persistence.toHex
import org.dashfoundation.dashsdk.security.IdentityKeySignBookkeeping
import org.dashfoundation.dashsdk.security.KeystoreSigner
import org.dashfoundation.dashsdk.security.KeystoreSignerNative
import org.dashfoundation.dashsdk.security.WalletStorage
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The identity signers a [PlatformWalletManager] builds ([IdentityKeySigners]),
 * run on the JVM: a real [WalletStorage] (with [RoundTripKeystore]), a real
 * [PlatformWalletPersistenceHandler] over an in-memory database, the manager's
 * own bookkeeping ([PersistedIdentityKeyBookkeeping]), and a stand-in for
 * Rust's signing calls ([FakeSignerNative]), so a sign goes through the
 * signer's whole stored-key path: lookup, decrypt, Rust's verdict, zeroing,
 * the record next to the entry and the identity keys' own records.
 *
 * The manager itself cannot be built on the JVM. That it builds every identity
 * signer, the unlock drain's and the startup's included, through this one
 * factory is checked in its source
 * ([shouldBuildEveryIdentitySignerOfTheManagerThroughTheOneFactory]).
 */
@RunWith(RobolectricTestRunner::class)
class IdentityKeySignersTest {

    private lateinit var context: Context
    private lateinit var db: DashDatabase
    private lateinit var keystore: RoundTripKeystore
    private lateinit var storage: WalletStorage
    private lateinit var handler: PlatformWalletPersistenceHandler
    private val native = FakeSignerNative()

    private val walletId = ByteArray(32) { 1 }
    private val groupId = ByteArray(32) { 2 }
    private val testnet = 1
    private val payload = ByteArray(40) { 3 }

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        db = DashDatabase.createInMemory(context)
        keystore = RoundTripKeystore()
        storage = WalletStorage(context, keystore)
        runBlocking { storage.deleteAll() }
        handler = newHandler()
    }

    @After
    fun tearDown() {
        db.close()
    }

    /** A handler over [db] whose deriver names each key's stored copy: what a restart builds. */
    private fun newHandler(): PlatformWalletPersistenceHandler =
        PlatformWalletPersistenceHandler(
            db,
            Dispatchers.Unconfined,
            NamesTheStoredCopy,
            storedTransactionInputs = StoredTransactionInputs { _, _ -> error("no transactions here") },
        )

    /** The manager's factory over [storage] and [handler], with [bookkeeping] or the manager's own. */
    private fun signers(
        bookkeeping: IdentityKeySignBookkeeping = PersistedIdentityKeyBookkeeping(
            handler = { handler },
            isStoredPrivateKeyUsable = { storage.isStoredCopyDecryptable(it) },
        ),
    ) = IdentityKeySigners(storage, Network.TESTNET, null, db.platformAddressDao(), bookkeeping, native)

    /**
     * The unlock drain and the startup sequence each build a signer of their
     * own (its own native handle, closed with it) through the manager's one
     * factory. A refusal through either is recorded on the refused key's own
     * row and lists the key as pending repair, now and after a restart; the
     * other key, which nothing refused, is not listed.
     */
    @Test
    fun shouldRecordRefusalsThroughTheDrainAndStartupSignersOnTheKeysRowsAcrossARestart() = runBlocking<Unit> {
        val identityId = ByteArray(32) { 10 }
        seedIdentity(identityId)
        val drainKey = ByteArray(33) { 11 }
        val startupKey = ByteArray(33) { 12 }
        val healthyKey = ByteArray(33) { 13 }
        for ((keyId, keyData) in listOf(drainKey, startupKey, healthyKey).withIndex()) {
            storage.storePrivateKey(keyData.toHex(), ByteArray(32) { 0x40 }, ownerWalletId = walletId)
            native.privateKeys[ECDSA_SECP256K1 to keyData.toHex()] = ByteArray(32) { (0x50 + keyId).toByte() }
            upsertKey(identityId, keyId, ECDSA_SECP256K1, keyData)
        }
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        val factory = signers()

        val drainSigner = factory.newSigner()
        val startupSigner = factory.newSigner()
        assertTrue("each signer has its own handle", drainSigner.nativeHandle != startupSigner.nativeHandle)
        val drainRefusal = drainSigner.use { it.signWithStoredKeyForTesting(drainKey, ECDSA_SECP256K1, payload) }
        val startupRefusal = startupSigner.use {
            it.signWithStoredKeyForTesting(startupKey, ECDSA_SECP256K1, payload)
        }
        assertEquals(2, native.destroyed.size)

        for (completion in listOf(drainRefusal, startupRefusal)) {
            assertNull(completion.signature)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, completion.code)
        }
        val refused = setOf(ref(identityId, 0, ECDSA_SECP256K1), ref(identityId, 1, ECDSA_SECP256K1))
        assertTrue(keyRow(identityId, 0).privateKeyRefused)
        assertTrue(keyRow(identityId, 1).privateKeyRefused)
        assertFalse(keyRow(identityId, 2).privateKeyRefused)
        assertEquals(refused, handler.pendingIdentityKeys.value.keys)
        assertEquals("listed after a restart", refused, restartedPendingKeys())
    }

    /**
     * Rust signing with the key's own stored copy, through a signer the
     * manager builds, ends the key's refusal. A host's write of the right
     * private key alone ends nothing: the key stays listed, and listed after
     * a restart. The signature with that copy clears the key's record and its
     * entry, and a restart lists nothing.
     */
    @Test
    fun shouldClearARefusalWhenAnIdentitySignerSignsWithTheKeysOwnCopy() = runBlocking<Unit> {
        val identityId = ByteArray(32) { 20 }
        seedIdentity(identityId)
        val keyData = ByteArray(33) { 21 }
        val keyHex = keyData.toHex()
        val ownPrivateKey = ByteArray(32) { 0x22 }
        native.privateKeys[ECDSA_SECP256K1 to keyHex] = ownPrivateKey
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x23 }, ownerWalletId = walletId)
        upsertKey(identityId, 0, ECDSA_SECP256K1, keyData)
        val ref = ref(identityId, 0, ECDSA_SECP256K1)

        signers().newSigner().use { signer ->
            assertNull(signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload).signature)
            assertEquals(setOf(ref), handler.pendingIdentityKeys.value.keys)

            storage.storePrivateKey(keyHex, ownPrivateKey, ownerWalletId = walletId)
            assertTrue("an unchecked write ends no refusal", keyRow(identityId, 0).privateKeyRefused)
            assertEquals(setOf(ref), handler.pendingIdentityKeys.value.keys)
            assertEquals(setOf(ref), restartedPendingKeys())

            val signed = signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)
        }

        assertFalse(keyRow(identityId, 0).privateKeyRefused)
        assertTrue(handler.pendingIdentityKeys.value.isEmpty())
        assertTrue("nothing is listed after a restart", restartedPendingKeys().isEmpty())
    }

    /**
     * A refusal whose rows' records fail leaves no rejected marker: the sign
     * still completes as key unavailable, and the key is still offered, so
     * the next sign Rust refuses records the rows and then the marker.
     */
    @Test
    fun shouldLeaveTheKeyOfferedWhenTheRefusalsRowRecordsFail() = runBlocking<Unit> {
        val keyData = ByteArray(33) { 70 }
        val keyHex = keyData.toHex()
        native.privateKeys[ECDSA_SECP256K1 to keyHex] = ByteArray(32) { 0x71 }
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x72 }, ownerWalletId = walletId)
        var roomFails = true
        var rowsRecorded = 0
        val bookkeeping = object : RecordsInStorageOnly() {
            override suspend fun signingKeyRefused(
                pubkeyHex: String,
                keyType: Int,
                recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
            ): Boolean = recordInStorage {
                if (roomFails) throw IllegalStateException("database or disk is full")
                rowsRecorded++
            }

            override suspend fun signingKeyAccepted(
                pubkeyHex: String,
                keyType: Int,
                isStillStored: suspend () -> Boolean,
            ) = Unit
        }

        signers(bookkeeping).newSigner().use { signer ->
            val refused = signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload)
            assertEquals(SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE, refused.code)
            assertFalse("no marker", storage.isPrivateKeyRejected(keyHex, ECDSA_SECP256K1))
            assertTrue("still offered", signer.canSignWith(keyData, ECDSA_SECP256K1))

            roomFails = false
            signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload)
            assertEquals(1, rowsRecorded)
            assertTrue(storage.isPrivateKeyRejected(keyHex, ECDSA_SECP256K1))
            assertFalse(signer.canSignWith(keyData, ECDSA_SECP256K1))
        }
    }

    /**
     * A signature through a [KeystoreSigner.registerAlias] mapping is made
     * with another key's entry, not the requested key's own copy, so it ends
     * no refusal of the requested key: its own copy is still the one Rust
     * refused.
     */
    @Test
    fun shouldKeepARefusalWhenAnIdentitySignerSignsThroughAnAlias() = runBlocking<Unit> {
        val identityId = ByteArray(32) { 30 }
        seedIdentity(identityId)
        val keyData = ByteArray(33) { 31 }
        val keyHex = keyData.toHex()
        val ownPrivateKey = ByteArray(32) { 0x32 }
        native.privateKeys[ECDSA_SECP256K1 to keyHex] = ownPrivateKey
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x33 }, ownerWalletId = walletId)
        upsertKey(identityId, 0, ECDSA_SECP256K1, keyData)
        // Another entry, which holds this key's private key.
        val aliasHex = ByteArray(20) { 34 }.toHex()
        storage.storePrivateKey(aliasHex, ownPrivateKey, ownerWalletId = walletId)

        signers().newSigner().use { signer ->
            assertNull(signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload).signature)
            signer.registerAlias(keyHex, aliasHex)
            val signed = signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)
        }

        assertTrue("the alias's signature ends no refusal", keyRow(identityId, 0).privateKeyRefused)
        assertEquals(setOf(ref(identityId, 0, ECDSA_SECP256K1)), handler.pendingIdentityKeys.value.keys)
        assertEquals(setOf(ref(identityId, 0, ECDSA_SECP256K1)), restartedPendingKeys())
    }

    /**
     * A signature as one key type ends only that type's refusal. An
     * SLH-DSA-SHA2-128s key and an ML-DSA-65 Hash256 key hold the same 32
     * bytes, so they share one stored copy, and both were refused at signing.
     * The copy is then rewritten with the ML-DSA-65 Hash256 key's private key:
     * Rust signs with it as that type, which ends that key's refusal, and
     * refuses it as the SLH-DSA key, whose refusal stays.
     */
    @Test
    fun shouldKeepARefusalOfAnotherKeyTypeWhenAnIdentitySignerSignsAsOneType() = runBlocking<Unit> {
        val slhIdentity = ByteArray(32) { 40 }
        val hashIdentity = ByteArray(32) { 41 }
        seedIdentity(slhIdentity)
        seedIdentity(hashIdentity)
        val keyData = ByteArray(32) { 42 }
        val keyHex = keyData.toHex()
        val hashPrivateKey = ByteArray(32) { 0x43 }
        native.privateKeys[SLH_DSA_SHA2_128S to keyHex] = ByteArray(32) { 0x44 }
        native.privateKeys[ML_DSA_65_HASH256 to keyHex] = hashPrivateKey
        storage.storePrivateKey(keyHex, ByteArray(32) { 0x45 }, ownerWalletId = walletId)
        upsertKey(slhIdentity, 1, SLH_DSA_SHA2_128S, keyData)
        upsertKey(hashIdentity, 2, ML_DSA_65_HASH256, keyData)

        signers().newSigner().use { signer ->
            assertNull(signer.signWithStoredKeyForTesting(keyData, SLH_DSA_SHA2_128S, payload).signature)
            assertNull(signer.signWithStoredKeyForTesting(keyData, ML_DSA_65_HASH256, payload).signature)
            assertTrue(keyRow(slhIdentity, 1).privateKeyRefused)
            assertTrue(keyRow(hashIdentity, 2).privateKeyRefused)

            storage.storePrivateKey(keyHex, hashPrivateKey, ownerWalletId = walletId)
            assertNotNull(signer.signWithStoredKeyForTesting(keyData, ML_DSA_65_HASH256, payload).signature)
            assertNull(signer.signWithStoredKeyForTesting(keyData, SLH_DSA_SHA2_128S, payload).signature)
        }

        assertFalse(keyRow(hashIdentity, 2).privateKeyRefused)
        assertTrue("the other type's refusal stays", keyRow(slhIdentity, 1).privateKeyRefused)
        val slhRef = ref(slhIdentity, 1, SLH_DSA_SHA2_128S)
        assertEquals(setOf(slhRef), handler.pendingIdentityKeys.value.keys)
        assertEquals(setOf(slhRef), restartedPendingKeys())
    }

    /**
     * A signature completes before its verification bookkeeping runs: here
     * that bookkeeping waits until the test lets it go, and the completion has
     * already reached the caller by then.
     */
    @Test
    fun shouldCompleteASignatureWithoutWaitingOnItsVerificationBookkeeping() = runBlocking<Unit> {
        val keyData = ByteArray(33) { 50 }
        val keyHex = keyData.toHex()
        val ownPrivateKey = ByteArray(32) { 0x51 }
        native.privateKeys[ECDSA_SECP256K1 to keyHex] = ownPrivateKey
        storage.storePrivateKey(keyHex, ownPrivateKey, ownerWalletId = walletId)
        val bookkeepingStarted = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()
        val waiting = object : RecordsInStorageOnly() {
            override suspend fun signingKeyAccepted(
                pubkeyHex: String,
                keyType: Int,
                isStillStored: suspend () -> Boolean,
            ) {
                bookkeepingStarted.complete(Unit)
                release.await()
            }
        }
        val token = 7L
        val completion = native.expectCompletion(token)

        signers(waiting).newSigner().use { signer ->
            signer.signAsync(keyData, ECDSA_SECP256K1, payload, token)
            val completed = withTimeout(TIMEOUT_MS) { completion.await() }
            assertNotNull("no signature: ${completed.message}", completed.signature)
            withTimeout(TIMEOUT_MS) { bookkeepingStarted.await() }
            assertFalse("the bookkeeping is still waiting", release.isCompleted)
            release.complete(Unit)
        }
    }

    /**
     * The verification bookkeeping is best-effort: a failure there leaves the
     * signature as it completed, and a cancellation there still propagates.
     */
    @Test
    fun shouldKeepTheSignatureWhenItsVerificationBookkeepingFailsAndPropagateItsCancellation() = runBlocking<Unit> {
        val keyData = ByteArray(33) { 60 }
        val keyHex = keyData.toHex()
        val ownPrivateKey = ByteArray(32) { 0x61 }
        native.privateKeys[ECDSA_SECP256K1 to keyHex] = ownPrivateKey
        storage.storePrivateKey(keyHex, ownPrivateKey, ownerWalletId = walletId)
        var failure: Throwable = IllegalStateException("Room is gone")
        val failing = object : RecordsInStorageOnly() {
            override suspend fun signingKeyAccepted(
                pubkeyHex: String,
                keyType: Int,
                isStillStored: suspend () -> Boolean,
            ) {
                throw failure
            }
        }

        signers(failing).newSigner().use { signer ->
            val signed = signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload)
            assertNotNull("no signature: ${signed.message}", signed.signature)

            failure = CancellationException("the signer's scope was cancelled")
            assertThrows(CancellationException::class.java) {
                runBlocking { signer.signWithStoredKeyForTesting(keyData, ECDSA_SECP256K1, payload) }
            }
        }
    }

    /**
     * Source check: the SDK builds no signer of identity keys that drops
     * their records. Outside `KeystoreSigner.kt` no code calls a
     * [KeystoreSigner] constructor (the public one, for hosts, records
     * WalletStorage facts only), [KeystoreSigner.forIdentityKeys] is called by
     * [IdentityKeySigners] alone, and the manager builds its own signer, the
     * unlock drain's, the startup's and the one-call signer of
     * `withAdditionalSigningKeys` (made in `withAdditionalSigningKeysSigner`) through `identityKeySigners.newSigner()`.
     */
    @Test
    fun shouldBuildEveryIdentitySignerOfTheManagerThroughTheOneFactory() {
        val root = findSdkMainSources()
        val violations = mutableListOf<String>()
        root.walkTopDown().filter { it.isFile && it.extension == "kt" }.forEach { file ->
            val code = file.readLines().filterNot { line ->
                val trimmed = line.trimStart()
                trimmed.startsWith("*") || trimmed.startsWith("//") || trimmed.startsWith("/*")
            }.joinToString("\n")
            val name = file.relativeTo(root).path
            if (file.name != "KeystoreSigner.kt" && CONSTRUCTOR_CALL.containsMatchIn(code)) {
                violations += "$name calls a KeystoreSigner constructor"
            }
            if (file.name != "IdentityKeySigners.kt" && "KeystoreSigner.forIdentityKeys(" in code) {
                violations += "$name builds an identity signer outside IdentityKeySigners"
            }
        }
        val manager = File(root, "wallet/PlatformWalletManager.kt").readText()
        assertEquals(
            "the manager's own signer, the drain's, the startup's and withAdditionalSigningKeys'",
            4,
            Regex("""identityKeySigners\.newSigner\(\)""").findAll(manager).count(),
        )
        for (function in listOf("unlockWalletFromKeystore", "startWalletSubsystems", "withAdditionalSigningKeysSigner")) {
            val start = Regex("""fun (<[^>]+> )?$function\(""").find(manager)?.range?.first ?: -1
            assertTrue("$function not found", start >= 0)
            val end = manager.indexOf("\n    /**", start).let { if (it < 0) manager.length else it }
            if ("identityKeySigners.newSigner()" !in manager.substring(start, end)) {
                violations += "$function does not build its signer through identityKeySigners"
            }
        }
        assertTrue(
            "Identity signers that would drop the keys' records:\n" + violations.joinToString("\n"),
            violations.isEmpty(),
        )
    }

    // ── Fixtures ──────────────────────────────────────────────────────

    /** Seed the wallet and identity rows a key row belongs to. */
    private fun seedIdentity(identityId: ByteArray) {
        handler.onPersistWalletMetadata(walletId, testnet, groupId, 0)
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityUpsert(
            walletId, identityId, 1, 0, true, 0, 2, true, walletId,
            emptyArray(), longArrayOf(), false, null, null, null,
            ByteArray(32), false, ByteArray(8), false, null,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    /** Persist key [keyId] of [identityId], of [keyType] with [keyData], at slot 3/5, in a round of its own. */
    private fun upsertKey(identityId: ByteArray, keyId: Int, keyType: Int, keyData: ByteArray) {
        handler.onChangesetBegin(walletId)
        handler.onPersistIdentityKeyUpsert(
            walletId, identityId, keyId, 0, 0, keyType.toByte(), false, false, 0,
            keyData, ByteArray(20), true, walletId,
            true, 3, 5, 0, ByteArray(32), null,
        )
        handler.onChangesetEnd(walletId, success = true)
    }

    private fun ref(identityId: ByteArray, keyId: Int, keyType: Int) =
        PlatformWalletPersistenceHandler.IdentityKeyRef(walletId.toHex(), identityId.toBase58String(), keyId, keyType)

    private suspend fun keyRow(identityId: ByteArray, keyId: Int): PublicKeyEntity =
        requireNotNull(db.publicKeyDao().getByIdentityAndKeyId(identityId.toBase58String(), keyId))

    /**
     * The keys a restart lists: a fresh handler and a fresh WalletStorage over
     * the same stores, rebuilt as `PlatformWalletManager.loadPersistedWallets`
     * rebuilds them.
     */
    private suspend fun restartedPendingKeys(): Set<PlatformWalletPersistenceHandler.IdentityKeyRef> {
        val restartedStorage = WalletStorage(context, keystore)
        val restarted = newHandler()
        restarted.reconstructPendingIdentityKeysFromPersistence(
            isStoredPrivateKeyUsable = { restartedStorage.isStoredCopyDecryptable(it) },
        )
        return restarted.pendingIdentityKeys.value.keys
    }

    private fun findSdkMainSources(): File {
        var dir: File? = File(System.getProperty("user.dir") ?: ".")
        while (dir != null) {
            for (candidate in listOf(
                File(dir, "src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "packages/kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
            )) {
                if (candidate.isDirectory) return candidate
            }
            dir = dir.parentFile
        }
        error("SDK main sources not found from ${System.getProperty("user.dir")}")
    }

    /** A deriver whose stored key is the copy named after the key's data, as the production deriver names it. */
    private object NamesTheStoredCopy : PrivateKeyDeriver {
        override fun deriveAndStore(
            walletId: ByteArray,
            publicKeyData: ByteArray,
            identityIndex: Int,
            keyIndex: Int,
            keyType: Int,
            force: Boolean,
        ): DerivedKeyStoreResult = DerivedKeyStoreResult("privkey." + publicKeyData.toHex(), wasNewlyCreated = false)

        override fun deleteUnownedStored(
            pubkeyHexes: Collection<String>,
            excludingWalletId: ByteArray,
        ): Set<String> = emptySet()
    }

    /** Bookkeeping that records a refusal next to the entry and nothing else. */
    private abstract class RecordsInStorageOnly : IdentityKeySignBookkeeping {
        override suspend fun signingKeyInvalidated(pubkeyHex: String) = Unit

        override suspend fun signingKeyRefused(
            pubkeyHex: String,
            keyType: Int,
            recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
        ): Boolean = recordInStorage {}
    }

    /**
     * Rust's signing calls as the signer meets them: a key type signs when
     * Rust signs it from a stored private key, and a private key signs for a
     * key only when it is the one [privateKeys] holds for that key type and
     * data; otherwise Rust's `NotFound`. A signature is a stand-in.
     */
    private class FakeSignerNative : KeystoreSignerNative {
        val privateKeys = HashMap<Pair<Int, String>, ByteArray>()
        val destroyed = mutableListOf<Long>()
        private var nextHandle = 1L
        private val completions = HashMap<Long, CompletableDeferred<KeystoreSigner.SignCompletion>>()

        /** The completion [token] will get. */
        fun expectCompletion(token: Long): CompletableDeferred<KeystoreSigner.SignCompletion> =
            CompletableDeferred<KeystoreSigner.SignCompletion>().also { completions[token] = it }

        override fun createSigner(bridge: NativeSignerBridge): Long = nextHandle++

        override fun destroySigner(handle: Long) {
            destroyed += handle
        }

        override fun completeSign(token: Long, signature: ByteArray?, errorCode: Int, errorMessage: String?) {
            completions[token]?.complete(KeystoreSigner.SignCompletion(signature, errorCode, errorMessage))
        }

        override fun identityPrivateKeySignsKeyType(keyType: Int): Boolean = keyType in SIGNING_TYPES

        override fun signWithIdentityPrivateKey(
            keyType: Int,
            publicKey: ByteArray,
            privateKey: ByteArray,
            network: Int,
            data: ByteArray,
        ): ByteArray? {
            val own = privateKeys[keyType to publicKey.toHex()]
            if (own == null || !own.contentEquals(privateKey)) {
                throw DashSDKException(DashSDKException.CODE_NOT_FOUND, "not this key's private key")
            }
            return data + byteArrayOf(keyType.toByte())
        }

        override fun signWithRawPrivateKey(privateKey: ByteArray, network: Int, data: ByteArray): ByteArray? =
            throw AssertionError("no scoped key signs here")
    }

    private companion object {
        /** Identity key type numbers (dpp's `KeyType`). */
        const val ECDSA_SECP256K1 = 0
        const val SLH_DSA_SHA2_128S = 8
        const val ML_DSA_65_HASH256 = 9

        /** The key types Rust signs from a stored private key. */
        val SIGNING_TYPES = setOf(0, 2, 5, 8, 9, 12)

        const val TIMEOUT_MS = 5_000L

        /** A call of a `KeystoreSigner` constructor: the class name, then its argument list. */
        val CONSTRUCTOR_CALL = Regex("""(?<![.\w])KeystoreSigner\s*\(""")
    }
}
