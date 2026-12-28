package org.dashfoundation.dashsdk.security

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.voting.MasternodeIdentityType
import org.dashfoundation.dashsdk.voting.MasternodeLoadedIdentityStore
import org.dashfoundation.dashsdk.voting.MasternodeRecordedVotingKey
import org.dashfoundation.dashsdk.voting.MasternodeRecordedVotingKeyUse
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheck
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyCheckOutcome
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyRules
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeySlot
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoad
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoadedIdentity
import org.dashfoundation.dashsdk.voting.recordRefusedLoad
import org.dashfoundation.dashsdk.voting.storeLoadedIdentity
import org.dashfoundation.dashsdk.voting.votingKeyCheck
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
import java.security.MessageDigest
import javax.crypto.BadPaddingException

/**
 * [MasternodeVotingKeyStore.storeIfAbsent] (Swift `KeychainManager.storeSpecialKeyIfAbsent`
 * with `.voting`) and [storeLoadedIdentity]: a stored key is never replaced, and a loaded
 * masternode identity is stored with its voting key. The voting address of a key is its first
 * 20 bytes here ([MasternodeVotingKeyStore.forTesting]); Rust's key rules are a fixed answer.
 */
@RunWith(RobolectricTestRunner::class)
class MasternodeVotingKeyStoreIfAbsentTest {

    private lateinit var storage: WalletStorage
    private lateinit var db: DashDatabase
    private lateinit var keys: MasternodeVotingKeyStore

    private val identityId = ByteArray(32) { (it + 1).toByte() }
    private val proTxHash = ByteArray(32) { 9 }
    private val testnet = 1
    private val devnet = 2

    /** Stores a key unless the check is [MasternodeVotingKeyCheck.Invalid]; records nothing. */
    private val rules = object : MasternodeVotingKeyRules {
        override fun outcome(
            check: MasternodeVotingKeyCheck,
            votingAddress: MasternodeVotingKeyAddress,
            slot: MasternodeVotingKeySlot,
        ) = MasternodeVotingKeyCheckOutcome(storeKey = check !is MasternodeVotingKeyCheck.Invalid, record = null)

        override fun use(recorded: MasternodeRecordedVotingKey?, storedVotingAddress: MasternodeVotingKeyAddress?) =
            MasternodeRecordedVotingKeyUse(canVote = true, checkBeforeUse = false)

        override fun siblingRecord(
            loaded: MasternodeVotingKeyCheck,
            loadedAddress: MasternodeVotingKeyAddress,
            sibling: MasternodeRecordedVotingKey?,
        ): MasternodeRecordedVotingKey? = null
    }

    @Before
    fun setUp() = runBlocking {
        storage = WalletStorage(ApplicationProvider.getApplicationContext(), ReadableKeysKeystore())
        storage.deleteAll()
        keys = MasternodeVotingKeyStore.forTesting(storage) { key -> key.copyOf(20) }
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        MasternodeVotingKeyStore.resetPendingForTesting()
    }

    @After
    fun tearDown() {
        db.close()
    }

    private fun key(byte: Int) = ByteArray(32) { byte.toByte() }

    private fun identifierOf(byte: Int) = MasternodeVotingKeyStore.identifierFor(identityId, ByteArray(20) { byte.toByte() })

    private suspend fun insertRow(votingIdentifier: String?, networkRaw: Int = testnet) {
        db.identityDao().upsert(
            IdentityEntity(
                identityId = identityId,
                identityType = "Masternode",
                votingPrivateKeyIdentifier = votingIdentifier,
                networkRaw = networkRaw,
            ),
        )
    }

    /** A load that checked the key [checkedKeyByte] names (its test voting address, [key]'s first 20 bytes). */
    private fun loaded(check: MasternodeVotingKeyCheck?, checkedKeyByte: Int = 2) = MasternodeVotingLoadedIdentity(
        role = MasternodeVotingLoadedIdentity.Role.OWNER,
        identityId = identityId,
        identityJson = """{"id":"x","balance":1234,"revision":7}""",
        votingKeyCheck = check,
        checkedVotingAddress = check?.let { MasternodeVotingKeyAddress.of(ByteArray(20) { checkedKeyByte.toByte() }) },
    )

    @Test
    fun shouldStoreAndRecordAKeyInAnEmptySlot() = runBlocking<Unit> {
        insertRow(votingIdentifier = null)

        val outcome = keys.storeIfAbsent(db, identityId, testnet, key(2))

        assertEquals(MasternodeKeyStoreOutcome.Stored(identifierOf(2)), outcome)
        assertEquals(identifierOf(2), db.identityDao().getByIdentityId(identityId)?.votingPrivateKeyIdentifier)
        assertArrayEquals(key(2), storage.retrievePrivateKey(identifierOf(2)))
    }

    @Test
    fun shouldReportTheSameStoredKeyAsAlreadyStoredWithoutWriting() = runBlocking<Unit> {
        insertRow(votingIdentifier = identifierOf(2))
        storage.storePrivateKey(identifierOf(2), key(2))

        assertEquals(
            MasternodeKeyStoreOutcome.AlreadyStored(identifierOf(2)),
            keys.storeIfAbsent(db, identityId, testnet, key(2)),
        )
    }

    @Test
    fun shouldKeepADifferentStoredKeyAndReportItsDigest() = runBlocking<Unit> {
        insertRow(votingIdentifier = identifierOf(1))
        storage.storePrivateKey(identifierOf(1), key(1))

        val outcome = keys.storeIfAbsent(db, identityId, testnet, key(2))

        assertEquals(
            MasternodeKeyStoreOutcome.Conflicting(MessageDigest.getInstance("SHA-256").digest(key(1))),
            outcome,
        )
        assertEquals(identifierOf(1), db.identityDao().getByIdentityId(identityId)?.votingPrivateKeyIdentifier)
        assertFalse(storage.hasPrivateKey(identifierOf(2)))
    }

    @Test
    fun shouldFailWhenTheKeptKeyCannotBeRead() = runBlocking<Unit> {
        insertRow(votingIdentifier = identifierOf(1))

        assertEquals(MasternodeKeyStoreOutcome.Failed, keys.storeIfAbsent(db, identityId, testnet, key(2)))
        assertEquals(identifierOf(1), db.identityDao().getByIdentityId(identityId)?.votingPrivateKeyIdentifier)
    }

    @Test
    fun shouldRefuseAnIdentityWithNoRowOnTheNetwork() = runBlocking<Unit> {
        insertRow(votingIdentifier = null, networkRaw = devnet)

        assertThrows(MasternodeIdentityNotStoredException::class.java) {
            runBlocking { keys.storeIfAbsent(db, identityId, testnet, key(2)) }
        }
        assertFalse(storage.hasPrivateKey(identifierOf(2)))
    }

    @Test
    fun shouldStoreALoadedIdentityWithItsVotingKey() = runBlocking<Unit> {
        val result = keys.storeLoadedIdentity(
            db, loaded(check = null), proTxHash, MasternodeIdentityType.EVONODE, testnet, key(2),
            alias = "node", rules = rules,
        )

        assertEquals(MasternodeLoadedIdentityStore.Saved(MasternodeKeyStoreOutcome.Stored(identifierOf(2))), result)
        val row = db.identityDao().getByIdentityId(identityId)!!
        assertEquals("Evonode", row.identityType)
        assertEquals(testnet, row.networkRaw)
        assertEquals("node", row.alias)
        assertEquals(1234L, row.balance)
        assertEquals(7L, row.revision)
        assertTrue(row.isLocal)
        assertArrayEquals(proTxHash, row.masternodeProTxHash)
        assertEquals("owner", row.masternodeRoleRaw)
        assertEquals(identifierOf(2), row.votingPrivateKeyIdentifier)
        assertTrue(db.identityDao().existsByVotingPrivateKeyIdentifier(identifierOf(2)))
    }

    @Test
    fun shouldStoreNothingWhenTheRulesRefuseTheCheckedKey() = runBlocking<Unit> {
        val result = keys.storeLoadedIdentity(
            db, loaded(MasternodeVotingKeyCheck.Invalid("not its key")), proTxHash,
            MasternodeIdentityType.MASTERNODE, testnet, key(2), rules = rules,
        )

        assertEquals(MasternodeLoadedIdentityStore.KeyRefused("not its key"), result)
        assertNull(db.identityDao().getByIdentityId(identityId))
        assertFalse(storage.hasPrivateKey(identifierOf(2)))
    }

    @Test
    fun shouldKeepAnotherStoredKeyOfALoadedIdentity() = runBlocking<Unit> {
        insertRow(votingIdentifier = identifierOf(1))
        storage.storePrivateKey(identifierOf(1), key(1))

        val result = keys.storeLoadedIdentity(
            db, loaded(MasternodeVotingKeyCheck.Valid), proTxHash, MasternodeIdentityType.MASTERNODE,
            testnet, key(2), rules = rules,
        )

        // The entered key was not stored, so the load's check of it is not recorded.
        assertEquals(
            MasternodeLoadedIdentityStore.Saved(
                MasternodeKeyStoreOutcome.Conflicting(MessageDigest.getInstance("SHA-256").digest(key(1))),
                checkRecorded = false,
            ),
            result,
        )
        assertEquals(identifierOf(1), db.identityDao().getByIdentityId(identityId)?.votingPrivateKeyIdentifier)
    }

    /** Stores a key unless its check is invalid, and records every check with the key's address. */
    private val recordingRules = object : MasternodeVotingKeyRules by rules {
        override fun outcome(
            check: MasternodeVotingKeyCheck,
            votingAddress: MasternodeVotingKeyAddress,
            slot: MasternodeVotingKeySlot,
        ) = MasternodeVotingKeyCheckOutcome(
            storeKey = check !is MasternodeVotingKeyCheck.Invalid,
            record = MasternodeRecordedVotingKey(check, votingAddress),
        )
    }

    @Test
    fun shouldReportTheLoadsCheckRecordedOnceItIsWrittenOnTheStoredKeysRow() = runBlocking<Unit> {
        val result = keys.storeLoadedIdentity(
            db, loaded(MasternodeVotingKeyCheck.Valid), proTxHash, MasternodeIdentityType.MASTERNODE,
            testnet, key(2), rules = recordingRules,
        )

        assertEquals(
            MasternodeLoadedIdentityStore.Saved(MasternodeKeyStoreOutcome.Stored(identifierOf(2)), checkRecorded = true),
            result,
        )
        val row = db.identityDao().getByIdentityId(identityId)!!
        assertEquals(MasternodeVotingKeyCheck.Valid, row.votingKeyCheck)
        assertArrayEquals(ByteArray(20) { 2 }, row.votingKeyCheckAddress)
        assertEquals(identifierOf(2), row.votingPrivateKeyIdentifier)
    }

    @Test
    fun shouldStoreNothingWhenTheKeyIsNotTheOneTheLoadChecked() = runBlocking<Unit> {
        assertThrows(IllegalArgumentException::class.java) {
            runBlocking {
                keys.storeLoadedIdentity(
                    db, loaded(MasternodeVotingKeyCheck.Valid, checkedKeyByte = 1), proTxHash,
                    MasternodeIdentityType.MASTERNODE, testnet, key(2), rules = rules,
                )
            }
        }
        assertNull(db.identityDao().getByIdentityId(identityId))
        assertFalse(storage.hasPrivateKey(identifierOf(2)))
    }

    /** Records every refusal of the same key, as Rust records an invalid check of a stored key. */
    private val refusalRules = object : MasternodeVotingKeyRules by rules {
        override fun outcome(
            check: MasternodeVotingKeyCheck,
            votingAddress: MasternodeVotingKeyAddress,
            slot: MasternodeVotingKeySlot,
        ) = MasternodeVotingKeyCheckOutcome(
            storeKey = check !is MasternodeVotingKeyCheck.Invalid,
            record = MasternodeRecordedVotingKey(check, votingAddress)
                .takeIf { check is MasternodeVotingKeyCheck.Invalid && slot is MasternodeVotingKeySlot.SameKey },
        )
    }

    @Test
    fun shouldRecordARefusedLoadOnTheRowHoldingTheSameKey() = runBlocking<Unit> {
        insertRow(votingIdentifier = identifierOf(2))

        val recorded = keys.recordRefusedLoad(
            db, MasternodeVotingLoad.Refused("rotated away", identityId), testnet, key(2), refusalRules,
        )

        assertTrue(recorded)
        val row = db.identityDao().getByIdentityId(identityId)!!
        assertEquals(MasternodeVotingKeyCheck.Invalid("rotated away"), row.votingKeyCheck)
        assertArrayEquals(ByteArray(20) { 2 }, row.votingKeyCheckAddress)
        assertEquals(identifierOf(2), row.votingPrivateKeyIdentifier)
    }

    @Test
    fun shouldRecordNothingForARefusalOfAnotherKeyNetworkOrNoVoter() = runBlocking<Unit> {
        assertFalse(
            keys.recordRefusedLoad(db, MasternodeVotingLoad.Refused("no row", identityId), testnet, key(2), refusalRules),
        )
        assertNull(db.identityDao().getByIdentityId(identityId))

        insertRow(votingIdentifier = identifierOf(1))
        assertFalse(
            keys.recordRefusedLoad(db, MasternodeVotingLoad.Refused("other key", identityId), testnet, key(2), refusalRules),
        )
        assertFalse(
            keys.recordRefusedLoad(db, MasternodeVotingLoad.Refused("no voter"), testnet, key(1), refusalRules),
        )
        assertFalse(
            keys.recordRefusedLoad(db, MasternodeVotingLoad.Refused("other net", identityId), devnet, key(1), refusalRules),
        )
        assertNull(db.identityDao().getByIdentityId(identityId)?.votingKeyCheckRaw)
    }

    @Test
    fun shouldWriteNothingWhenTheLoadedIdentitysBalanceCannotBeRead() = runBlocking<Unit> {
        insertRow(votingIdentifier = null)
        db.identityDao().upsert(db.identityDao().getByIdentityId(identityId)!!.copy(balance = 77L))
        for (json in listOf("""{"id":"x"}""", """{"balance":-5}""", """{"balance":1.5}""", """{"balance":true}""", "not json")) {
            val load = MasternodeVotingLoadedIdentity(
                MasternodeVotingLoadedIdentity.Role.OWNER, identityId, json, MasternodeVotingKeyCheck.Valid,
                MasternodeVotingKeyAddress.of(ByteArray(20) { 2 }),
            )
            assertThrows(json, DashSdkError.SerializationError::class.java) {
                runBlocking {
                    keys.storeLoadedIdentity(
                        db, load, proTxHash, MasternodeIdentityType.MASTERNODE, testnet, key(2), rules = rules,
                    )
                }
            }
        }
        val row = db.identityDao().getByIdentityId(identityId)!!
        assertEquals(77L, row.balance)
        assertNull(row.votingPrivateKeyIdentifier)
        assertFalse(storage.hasPrivateKey(identifierOf(2)))
    }

    @Test
    fun shouldFindTheIdentifierALoadedIdentityStoredForAVoteByIdentityId() = runBlocking<Unit> {
        keys.storeLoadedIdentity(
            db, loaded(MasternodeVotingKeyCheck.Valid), proTxHash, MasternodeIdentityType.MASTERNODE,
            testnet, key(2), rules = rules,
        )

        assertEquals(identifierOf(2), MasternodeVotingKeyStore.storedIdentifierOf(db, identityId, testnet))
    }

    @Test
    fun shouldFindNoIdentifierForAnIdentityStoredOnAnotherNetworkOrWithNoKey() = runBlocking<Unit> {
        assertNull(MasternodeVotingKeyStore.storedIdentifierOf(db, identityId, testnet))

        insertRow(votingIdentifier = identifierOf(2), networkRaw = devnet)
        assertNull(MasternodeVotingKeyStore.storedIdentifierOf(db, identityId, testnet))

        insertRow(votingIdentifier = null, networkRaw = testnet)
        assertNull(MasternodeVotingKeyStore.storedIdentifierOf(db, identityId, testnet))
    }

    @Test
    fun shouldRefuseAnIdentityIdThatIsNot32BytesWhenLookingUpItsIdentifier() {
        assertThrows(IllegalArgumentException::class.java) {
            runBlocking { MasternodeVotingKeyStore.storedIdentifierOf(db, ByteArray(20), testnet) }
        }
    }

    @Test
    fun shouldRefuseALoadedIdentityStoredForAnotherNetwork() = runBlocking<Unit> {
        insertRow(votingIdentifier = null, networkRaw = devnet)

        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                keys.storeLoadedIdentity(
                    db, loaded(check = null), proTxHash, MasternodeIdentityType.MASTERNODE, testnet, key(2),
                    rules = rules,
                )
            }
        }
        assertEquals(devnet, db.identityDao().getByIdentityId(identityId)?.networkRaw)
    }
}

/**
 * A [KeystoreManager] whose identity-key "encryption" keeps the bytes and can read them back
 * under the one alias it writes, so a JVM test can compare a stored key (the conflict digest)
 * without an AndroidKeyStore.
 */
private class ReadableKeysKeystore : KeystoreManager(KeySecurityPolicy.AUTH_GATED) {
    private val fingerprint = "readable-test"

    override val keysAlias: String get() = KEYS_ALIAS_AUTH_GATED

    override fun effectiveKeySecurityPolicy(): KeySecurityPolicy = KeySecurityPolicy.AUTH_GATED

    override fun keysAliasFingerprint(alias: String): String = fingerprint

    override fun keysAliasFingerprintOrNull(alias: String): String? =
        fingerprint.takeIf { alias == KEYS_ALIAS_AUTH_GATED }

    override fun hasIdentityKeysKey(alias: String): Boolean = alias == KEYS_ALIAS_AUTH_GATED

    /** An RSA-sized blob (the shape `isKeysBlobDecryptable` checks): the length, then the bytes. */
    override fun encryptForIdentityKeys(plaintext: ByteArray): KeysAliasEncryptedBlob {
        // `KeystoreManager` keys are 2048-bit RSA, so its blobs are 256 bytes.
        val ciphertext = ByteArray(2048 / 8)
        ciphertext[0] = plaintext.size.toByte()
        plaintext.copyInto(ciphertext, 1)
        return KeysAliasEncryptedBlob(
            EncryptedBlob(iv = ByteArray(0), ciphertext = ciphertext),
            keyFingerprint = fingerprint,
            alias = KEYS_ALIAS_AUTH_GATED,
        )
    }

    override fun decrypt(blob: EncryptedBlob, alias: String): ByteArray {
        if (alias != KEYS_ALIAS_AUTH_GATED) throw BadPaddingException("wrong key for $alias")
        return blob.ciphertext.copyOfRange(1, 1 + (blob.ciphertext[0].toInt() and 0xFF))
    }
}
