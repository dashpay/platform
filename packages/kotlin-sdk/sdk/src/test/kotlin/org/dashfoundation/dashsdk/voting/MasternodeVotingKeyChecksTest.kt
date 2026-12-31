package org.dashfoundation.dashsdk.voting

import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The marshalling and persistence of the masternode voting key check (port of Swift
 * `SDK+MasternodeVotingKeyCheck.swift` and the check fields of `PersistentIdentity.swift`).
 * The rules are rs-sdk's, tested there; the JSON these decode is the shape
 * `rs-unified-sdk-jni`'s `should_write_the_json_the_kotlin_decoder_reads` pins, and the JNI
 * bindings are exercised by `FfiSmokeTest.masternodeVotingKeyCheckSymbolsBindAndRejectInvalidInput`.
 * The rules here are a recorder that returns what each test sets, never a copy of Rust's.
 */
@RunWith(RobolectricTestRunner::class)
class MasternodeVotingKeyChecksTest {

    private val testnet = 1
    private val mainnet = 0
    private val identityId = ByteArray(32) { (it + 1).toByte() }
    private val addressA = MasternodeVotingKeyAddress.of(ByteArray(20) { 0x0a })!!
    private val addressB = MasternodeVotingKeyAddress.of(ByteArray(20) { 0x0b })!!
    private val identifierA = MasternodeVotingKeyStore.identifierFor(identityId, addressA.bytes)
    private val identifierB = MasternodeVotingKeyStore.identifierFor(identityId, addressB.bytes)

    private lateinit var db: DashDatabase

    @Before
    fun setUp() {
        db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
    }

    @After
    fun tearDown() {
        db.close()
    }

    // ── JSON from the JNI exports ────────────────────────────────────────

    @Test
    fun shouldDecodeEachVerdictWithItsMessage() {
        assertEquals(
            MasternodeVotingKeyCheck.Valid,
            MasternodeVotingKeyCheckCodec.decodeCheck("""{"verdict":0,"message":null}"""),
        )
        assertEquals(
            MasternodeVotingKeyCheck.Invalid("no \"key\""),
            MasternodeVotingKeyCheckCodec.decodeCheck("""{"message":"no \"key\"","verdict":1}"""),
        )
        assertEquals(
            MasternodeVotingKeyCheck.Undetermined("timeout"),
            MasternodeVotingKeyCheckCodec.decodeCheck("""{"verdict":2,"message":"timeout"}"""),
        )
    }

    @Test
    fun shouldRefuseAnUnknownVerdictOrNoAnswer() {
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeCheck("""{"verdict":3,"message":null}""")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeCheck(null)
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeCheck("not json")
        }
    }

    /** A record of the check's own kind keeps the check's message (Swift `recordedKey`). */
    @Test
    fun shouldDecodeAnOutcomeKeepingTheChecksMessage() {
        val address = "0a".repeat(20)
        val undetermined = MasternodeVotingKeyCheck.Undetermined("timeout")
        assertEquals(
            MasternodeVotingKeyCheckOutcome(true, MasternodeRecordedVotingKey(undetermined, addressA)),
            MasternodeVotingKeyCheckCodec.decodeOutcome(
                """{"storeKey":true,"record":{"check":3,"votingAddress":"$address"}}""",
                preferring = undetermined,
            ),
        )
        // A refusal recorded for a check of another kind carries no message.
        assertEquals(
            MasternodeVotingKeyCheckOutcome(
                false,
                MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Invalid(""), addressA),
            ),
            MasternodeVotingKeyCheckCodec.decodeOutcome(
                """{"storeKey":false,"record":{"check":2,"votingAddress":"$address"}}""",
                preferring = MasternodeVotingKeyCheck.Valid,
            ),
        )
        assertEquals(
            MasternodeVotingKeyCheckOutcome(true, null),
            MasternodeVotingKeyCheckCodec.decodeOutcome(
                """{"storeKey":true,"record":null}""",
                preferring = undetermined,
            ),
        )
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeOutcome(
                """{"storeKey":true,"record":{"check":1,"votingAddress":"0a"}}""",
                preferring = MasternodeVotingKeyCheck.Valid,
            )
        }
    }

    @Test
    fun shouldDecodeTheUseOfAStoredKey() {
        assertEquals(
            MasternodeRecordedVotingKeyUse(canVote = false, checkBeforeUse = true),
            MasternodeVotingKeyCheckCodec.decodeUse("""{"canVote":false,"checkBeforeUse":true}"""),
        )
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeUse("""{"canVote":true}""")
        }
    }

    /** The load JSON `rs-unified-sdk-jni`'s `should_write_the_load_json_the_kotlin_decoder_reads` pins. */
    @Test
    fun shouldDecodeEachLoadKind() {
        val id = "cd".repeat(32)
        val voter = MasternodeVotingKeyCheckCodec.decodeLoad(
            """{"kind":1,"identityId":"$id","identityJson":"{\"id\":\"x\"}","votingKeyVerdict":0,"message":null}""",
        ) as MasternodeVotingLoad.Loaded
        assertEquals(MasternodeVotingLoadedIdentity.Role.VOTER, voter.identity.role)
        assertArrayEquals(ByteArray(32) { 0xcd.toByte() }, voter.identity.identityId)
        assertEquals("""{"id":"x"}""", voter.identity.identityJson)
        assertEquals(MasternodeVotingKeyCheck.Valid, voter.identity.votingKeyCheck)

        val owner = MasternodeVotingKeyCheckCodec.decodeLoad(
            """{"kind":0,"identityId":"$id","identityJson":"{}","votingKeyVerdict":2,"message":"down"}""",
        ) as MasternodeVotingLoad.Loaded
        assertEquals(MasternodeVotingLoadedIdentity.Role.OWNER, owner.identity.role)
        assertEquals(MasternodeVotingKeyCheck.Undetermined("down"), owner.identity.votingKeyCheck)

        val noKey = MasternodeVotingKeyCheckCodec.decodeLoad(
            """{"kind":0,"identityId":"$id","identityJson":"{}","votingKeyVerdict":null,"message":null}""",
        ) as MasternodeVotingLoad.Loaded
        assertNull(noKey.identity.votingKeyCheck)

        assertEquals(
            MasternodeVotingLoad.Refused("no owner"),
            MasternodeVotingKeyCheckCodec.decodeLoad(
                """{"kind":2,"identityId":null,"identityJson":null,"votingKeyVerdict":null,"message":"no owner"}""",
            ),
        )
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeLoad("""{"kind":1,"identityId":"ab","identityJson":"{}"}""")
        }

        // A voting key refused for a voter identity names it.
        val refused = MasternodeVotingKeyCheckCodec.decodeLoad(
            """{"kind":2,"identityId":"${"ef".repeat(32)}","identityJson":null,"votingKeyVerdict":1,"message":"rotated"}""",
        ) as MasternodeVotingLoad.Refused
        assertEquals("rotated", refused.message)
        assertArrayEquals(ByteArray(32) { 0xef.toByte() }, refused.votingKeyRefusedFor)
        assertThrows(DashSdkError.SerializationError::class.java) {
            MasternodeVotingKeyCheckCodec.decodeLoad(
                """{"kind":2,"identityId":null,"identityJson":null,"votingKeyVerdict":1,"message":"x"}""",
            )
        }
    }

    @Test
    fun shouldReadTheRecordedRoleAndRefuseAVoterAsARecipient() {
        assertEquals(null, row(identifierA).masternodeRole)
        assertEquals(MasternodeVotingLoadedIdentity.Role.OWNER, row(identifierA).copy(masternodeRoleRaw = "owner").masternodeRole)
        assertTrue(row(identifierA).copy(masternodeRoleRaw = "voter").isVotingOnlyIdentity)
        assertFalse(row(identifierA).copy(masternodeRoleRaw = "owner").isVotingOnlyIdentity)
        assertFalse(row(identifierA).copy(masternodeRoleRaw = "something newer").isVotingOnlyIdentity)
    }

    /** The JSON `siblingVotingKeyRecord` writes; an undetermined record carries the recheck note. */
    @Test
    fun shouldDecodeASiblingRecord() {
        assertNull(MasternodeVotingKeyCheckCodec.decodeSiblingRecord("""{"record":null}"""))
        assertEquals(
            MasternodeRecordedVotingKey(
                MasternodeVotingKeyCheck.Undetermined(MasternodeVotingKeyCheckCodec.CHECK_AGAIN_AFTER_ANOTHER_KEY_MESSAGE),
                addressA,
            ),
            MasternodeVotingKeyCheckCodec.decodeSiblingRecord(
                """{"record":{"check":3,"votingAddress":"${"0a".repeat(20)}"}}""",
            ),
        )
    }

    /**
     * The sibling write: every other row on the network for the same pro_tx_hash is given to
     * Rust with its own record, and what Rust returns is written; the loaded row and rows on
     * another network or for another masternode are left alone.
     */
    @Test
    fun shouldRecordWhatRustSaysForTheOtherKeysOfTheMasternode() = runBlocking {
        val proTxHash = ByteArray(32) { (0x40 + it).toByte() }
        val siblingId = ByteArray(32) { 6 }
        val siblingIdentifier = MasternodeVotingKeyStore.identifierFor(siblingId, addressB.bytes)
        db.identityDao().upsert(row(identifierA).copy(masternodeProTxHash = proTxHash))
        db.identityDao().upsert(
            row(siblingIdentifier).copy(
                identityId = siblingId,
                masternodeProTxHash = proTxHash,
                votingKeyCheckRaw = "valid",
                votingKeyCheckAddress = addressB.bytes,
            ),
        )
        db.identityDao().upsert(
            row(null).copy(identityId = ByteArray(32) { 7 }, masternodeProTxHash = ByteArray(32) { 1 }),
        )
        val recheck = MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Undetermined("again"), addressB)
        val rules = SiblingRules(recheck)

        val written = MasternodeVotingKeyRecords.recordSiblings(
            db, testnet, proTxHash, identityId, identifierA, MasternodeVotingKeyCheck.Valid, rules,
        )

        assertEquals(1, written)
        assertEquals(
            listOf(MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Valid, addressB)),
            rules.asked,
        )
        assertEquals(recheck, db.identityDao().getByIdentityId(siblingId)!!.recordedVotingKey)
        assertNull(db.identityDao().getByIdentityId(identityId)!!.votingKeyCheckRaw)
    }

    /** Answers [answer] for every sibling and records what it was given. */
    private class SiblingRules(val answer: MasternodeRecordedVotingKey?) : MasternodeVotingKeyRules {
        val asked = mutableListOf<MasternodeRecordedVotingKey?>()

        override fun outcome(
            check: MasternodeVotingKeyCheck,
            votingAddress: MasternodeVotingKeyAddress,
            slot: MasternodeVotingKeySlot,
        ): MasternodeVotingKeyCheckOutcome = error("unused")

        override fun use(
            recorded: MasternodeRecordedVotingKey?,
            storedVotingAddress: MasternodeVotingKeyAddress?,
        ): MasternodeRecordedVotingKeyUse = error("unused")

        override fun siblingRecord(
            loaded: MasternodeVotingKeyCheck,
            loadedAddress: MasternodeVotingKeyAddress,
            sibling: MasternodeRecordedVotingKey?,
        ): MasternodeRecordedVotingKey? {
            asked += sibling
            return answer
        }
    }

    /** The C enum values the JNI exports read, as `rs-sdk-ffi`'s `voting_key_check.rs` declares. */
    @Test
    fun shouldPassTheCEnumValues() {
        val codec = MasternodeVotingKeyCheckCodec
        assertEquals(0, codec.verdictOf(MasternodeVotingKeyCheck.Valid))
        assertEquals(1, codec.verdictOf(MasternodeVotingKeyCheck.Invalid("x")))
        assertEquals(2, codec.verdictOf(MasternodeVotingKeyCheck.Undetermined("x")))
        assertEquals(0, codec.slotOf(MasternodeVotingKeySlot.Empty))
        assertEquals(1, codec.slotOf(MasternodeVotingKeySlot.SameKey(null)))
        assertEquals(2, codec.slotOf(MasternodeVotingKeySlot.DifferentKey))
        assertEquals(0, codec.recordedCheckOf(null))
        assertEquals(1, codec.recordedCheckOf(MasternodeVotingKeyCheck.Valid))
        assertEquals(2, codec.recordedCheckOf(MasternodeVotingKeyCheck.Invalid("x")))
        assertEquals(3, codec.recordedCheckOf(MasternodeVotingKeyCheck.Undetermined("x")))
    }

    // ── The row ──────────────────────────────────────────────────────────

    @Test
    fun shouldReadTheStoredKeysAddressFromItsIdentifierWithoutAKey() {
        assertEquals(addressA, row(identifierA).storedVotingKeyAddress)
        assertNull(row(null).storedVotingKeyAddress)
        assertNull(row("not an identifier").storedVotingKeyAddress)
        assertNull(MasternodeVotingKeyAddress.of(ByteArray(19)))
    }

    /** A check recorded without a whole address is nothing recorded, as Swift reads it. */
    @Test
    fun shouldReadARecordOnlyWithItsAddress() {
        val withAddress = row(identifierA).copy(
            votingKeyCheckRaw = "invalid",
            votingKeyCheckMessage = "rotated",
            votingKeyCheckAddress = addressA.bytes,
        )
        assertEquals(
            MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Invalid("rotated"), addressA),
            withAddress.recordedVotingKey,
        )
        assertEquals(MasternodeVotingKeyCheck.Invalid("rotated"), withAddress.votingKeyCheck)
        assertNull(withAddress.copy(votingKeyCheckAddress = null).recordedVotingKey)
        assertNull(withAddress.copy(votingKeyCheckAddress = ByteArray(5)).recordedVotingKey)
        assertNull(withAddress.copy(votingKeyCheckRaw = "something newer").recordedVotingKey)
    }

    // ── Recording what Rust says ─────────────────────────────────────────

    @Test
    fun shouldWriteTheRecordRustReturnsWithItsAddress() = runBlocking {
        db.identityDao().upsert(row(identifierA))
        val check = MasternodeVotingKeyCheck.Undetermined("timeout")
        val rules = RecordingRules(
            MasternodeVotingKeyCheckOutcome(true, MasternodeRecordedVotingKey(check, addressA)),
        )

        val outcome = MasternodeVotingKeyRecords.record(db, identityId, testnet, identifierA, check, rules)

        assertEquals(rules.answer, outcome)
        assertEquals(listOf(Triple(check, addressA, MasternodeVotingKeySlot.SameKey(null))), rules.asked)
        val stored = db.identityDao().getByIdentityId(identityId)!!
        assertEquals("undetermined", stored.votingKeyCheckRaw)
        assertEquals("timeout", stored.votingKeyCheckMessage)
        assertArrayEquals(addressA.bytes, stored.votingKeyCheckAddress)
    }

    /** The same key is reported to Rust with the record the row holds now. */
    @Test
    fun shouldReportTheSameKeyWithItsCurrentRecord() = runBlocking {
        val valid = MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Valid, addressA)
        db.identityDao().upsert(
            row(identifierA).copy(votingKeyCheckRaw = "valid", votingKeyCheckAddress = addressA.bytes),
        )
        val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, null))

        MasternodeVotingKeyRecords.record(
            db, identityId, testnet, identifierA, MasternodeVotingKeyCheck.Undetermined("down"), rules,
        )

        assertEquals(MasternodeVotingKeySlot.SameKey(valid), rules.asked.single().third)
        // A null record leaves what is recorded unchanged.
        assertEquals(valid, db.identityDao().getByIdentityId(identityId)!!.recordedVotingKey)
    }

    /**
     * A refusal another check recorded for the same key after it was stored, before this
     * answer is written, is weighed by Rust: the slot it is given carries that refusal, so an
     * inconclusive answer cannot erase it unseen.
     */
    @Test
    fun shouldWeighARefusalRecordedMeanwhileForTheSameKey() = runBlocking {
        db.identityDao().upsert(row(identifierA))
        val refusal = MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Invalid("rotated"), addressA)
        // The second writer: another check records the refusal after the key was stored.
        db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "invalid", "rotated", addressA.bytes)
        val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, null))

        MasternodeVotingKeyRecords.record(
            db, identityId, testnet, identifierA, MasternodeVotingKeyCheck.Undetermined("down"), rules,
        )

        assertEquals(MasternodeVotingKeySlot.SameKey(refusal), rules.asked.single().third)
        assertEquals(refusal, db.identityDao().getByIdentityId(identityId)!!.recordedVotingKey)
    }

    /**
     * An answer about a key the row no longer names (replaced during the check), or for a row
     * gone or on another network, is dropped without asking Rust.
     */
    @Test
    fun shouldDropAnAnswerAboutAKeyTheRowNoLongerNames() = runBlocking {
        val rules = RecordingRules(
            MasternodeVotingKeyCheckOutcome(
                true,
                MasternodeRecordedVotingKey(MasternodeVotingKeyCheck.Valid, addressA),
            ),
        )
        suspend fun record(network: Int = testnet) = MasternodeVotingKeyRecords.record(
            db, identityId, network, identifierA, MasternodeVotingKeyCheck.Valid, rules,
        )

        assertNull("no row", record())
        db.identityDao().upsert(row(identifierB))
        assertNull("another key", record())
        db.identityDao().upsert(row(identifierA, network = mainnet))
        assertNull("another network", record())
        assertEquals(emptyList<Any>(), rules.asked)
        assertNull(db.identityDao().getByIdentityId(identityId)!!.votingKeyCheckRaw)
    }

    /**
     * Recovery: a key stored by a load that died before its check was recorded keeps whatever
     * the row held, which is either nothing or a record of the previous key's address. Rust
     * reads both as never checked for the stored key, so it is checked when picked, and
     * nothing looks checked that was not.
     */
    @Test
    fun shouldLeaveAReplacedKeyUncheckedWhenItsRecordWasNeverWritten() = runBlocking {
        db.identityDao().upsert(
            row(identifierA).copy(votingKeyCheckRaw = "valid", votingKeyCheckAddress = addressA.bytes),
        )
        // The replacement's row write, then the process dies before the record write.
        db.identityDao().replaceVotingPrivateKeyIdentifier(identityId, testnet, identifierA, identifierB, 0L)

        val stored = db.identityDao().getByIdentityId(identityId)!!
        assertEquals(addressB, stored.storedVotingKeyAddress)
        // The only record left is made of another key.
        assertEquals(addressA, stored.recordedVotingKey?.votingAddress)
        val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, null))
        stored.storedVotingKeyUse(rules)
        assertEquals(addressB, rules.usedWith.single().second)
    }

    private val hash = ByteArray(32) { it.toByte() }
    private val valid = MasternodeVotingKeyCheck.Valid
    private val refusal = MasternodeVotingKeyCheck.Invalid("rotated")
    private val unknown = MasternodeVotingKeyCheck.Undetermined("offline")
    private val allow = MasternodeRecordedVotingKeyUse(canVote = true, checkBeforeUse = false)
    private val deny = MasternodeRecordedVotingKeyUse(canVote = false, checkBeforeUse = false)
    private val verify = MasternodeRecordedVotingKeyUse(canVote = true, checkBeforeUse = true)

    @Test
    fun shouldSignValidWithoutChecking() = exercise("valid", allow, votes = 1)

    @Test
    fun shouldSignALegacyValidKeyWithoutABinding() = runBlocking {
        db.identityDao().upsert(row(identifierA).copy(votingKeyCheckRaw = "valid", votingKeyCheckAddress = addressA.bytes))
        val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, null), listOf(allow))
        withCheckedVotingKey(db, identityId, testnet, identifierA, rules, { _, _ -> error("unexpected check") }) { binding, address ->
            assertNull(binding)
            assertEquals(addressA, address)
        }
    }

    @Test
    fun shouldRefuseALegacyKeyNeedingACheckWithoutABinding() = runBlocking {
        for (raw in listOf(null, "undetermined")) {
            val before = row(identifierA).copy(votingKeyCheckRaw = raw, votingKeyCheckAddress = raw?.let { addressA.bytes })
            db.identityDao().upsert(before)
            val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, null), listOf(verify))
            val result = runCatching {
                withCheckedVotingKey(db, identityId, testnet, identifierA, rules, { _, _ -> error("unexpected check") }) { _, _ ->
                    error("unexpected vote")
                }
            }
            assertTrue(result.exceptionOrNull() is MasternodeVotingKeyRefusedException)
            assertEquals(before.recordedVotingKey to addressA, rules.usedWith.single())
        }
    }

    @Test
    fun shouldDemoteThePreviousVotingAddressBeforeSigning() = checkRotation(failWrite = false)

    @Test
    fun shouldRollBackBothRowsIfTheSiblingWriteFails() = checkRotation(failWrite = true)

    private fun checkRotation(failWrite: Boolean) = runBlocking<Unit> {
        val dao = db.identityDao()
        val previousId = identityId.reversedArray()
        val previousIdentifier = MasternodeVotingKeyStore.identifierFor(previousId, addressB.bytes)
        dao.upsert(row(previousIdentifier).copy(
            identityId = previousId, masternodeProTxHash = hash, votingKeyCheckRaw = "valid", votingKeyCheckAddress = addressB.bytes,
        ))
        dao.upsert(row(identifierA).copy(masternodeProTxHash = hash))
        if (failWrite) {
            db.openHelper.writableDatabase.execSQL(
                "CREATE TRIGGER refuse_sibling BEFORE UPDATE ON identities WHEN NEW.votingKeyCheckRaw = 'undetermined' " +
                    "BEGIN SELECT RAISE(ABORT, 'save failed'); END",
            )
        }
        val checked = MasternodeRecordedVotingKey(valid, addressA)
        val previous = MasternodeRecordedVotingKey(valid, addressB)
        val demoted = MasternodeRecordedVotingKey(unknown, addressB)
        val rules = RecordingRules(MasternodeVotingKeyCheckOutcome(true, checked), listOf(verify, allow), demoted)
        var signed = false
        val result = runCatching {
            withCheckedVotingKey(db, identityId, testnet, identifierA, rules, { _, _ -> valid }) { _, _ ->
                signed = true
                assertEquals(checked, dao.getByIdentityId(identityId)!!.recordedVotingKey)
                assertEquals(demoted, dao.getByIdentityId(previousId)!!.recordedVotingKey)
            }
        }
        assertEquals(!failWrite, signed)
        if (failWrite) {
            assertTrue(result.exceptionOrNull() is MasternodeVotingKeyRefusedException)
            assertNull(dao.getByIdentityId(identityId)!!.recordedVotingKey)
            assertEquals(previous, dao.getByIdentityId(previousId)!!.recordedVotingKey)
        } else {
            result.getOrThrow()
        }
        assertEquals(Triple(valid, addressA, previous), rules.siblings.single())
    }

    @Test
    fun shouldRefuseInvalidWithoutChecking() = exercise("invalid", deny, votes = 0)

    @Test
    fun shouldCheckAndSaveBeforeSigning() = exercise(null, verify, valid, allow, votes = 1)

    @Test
    fun shouldRecheckUndeterminedAndSaveRefusal() = exercise("undetermined", verify, refusal, deny, votes = 0)

    @Test
    fun shouldCheckStaleRecordOnceAndAllowUndetermined() =
        exercise("invalid", verify, unknown, verify, votes = 1, previousAddress = addressB)

    @Test
    fun shouldStopWhenCheckThrows() = exercise(null, verify, votes = 0)

    @Test
    fun shouldDropAnswerWhenKeyChanges() = exercise(null, verify, valid, votes = 0, duringCheck = {
        db.identityDao().replaceVotingPrivateKeyIdentifier(identityId, testnet, identifierA, identifierB, 0L)
    })

    @Test
    fun shouldSignAfterConcurrentValidation() = exercise(null, verify, valid, allow, votes = 1, duringCheck = {
        db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "valid", null, addressA.bytes)
    }, concurrentRecord = valid, concurrentUse = allow)

    @Test
    fun shouldSignAfterConcurrentUndeterminedCheck() =
        exercise("undetermined", verify, unknown, verify, votes = 1, duringCheck = {
            db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "undetermined", "first timeout", addressA.bytes)
        }, concurrentRecord = MasternodeVotingKeyCheck.Undetermined("first timeout"), concurrentUse = verify)

    @Test
    fun shouldKeepConcurrentValidationWhenCheckIsUndetermined() =
        exercise(null, verify, unknown, allow, votes = 1, duringCheck = {
            db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "valid", null, addressA.bytes)
        }, concurrentRecord = valid, concurrentUse = allow, keepRecord = true)

    @Test
    fun shouldRecordOwnRefusalOverConcurrentValidation() =
        exercise(null, verify, refusal, deny, votes = 0, duringCheck = {
            db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "valid", null, addressA.bytes)
        }, concurrentRecord = valid, concurrentUse = allow)

    @Test
    fun shouldKeepConcurrentRefusal() = exercise(null, verify, valid, votes = 0, duringCheck = {
        db.identityDao().recordVotingKeyCheck(identityId, testnet, identifierA, "invalid", "rotated", addressA.bytes)
    }, concurrentRecord = refusal, concurrentUse = deny)

    @Test
    fun shouldStopIfRecordCannotBeSaved() = exercise(null, verify, valid, votes = 0, duringCheck = {
        db.openHelper.writableDatabase.execSQL(
            "CREATE TRIGGER refuse BEFORE UPDATE ON identities BEGIN SELECT RAISE(ABORT, 'save failed'); END",
        )
    }, saveFails = true)

    @Test
    fun shouldNotSignWhenTheRecordWriteAffectedNoRow() = exercise(null, verify, valid, votes = 0, duringCheck = {
        db.openHelper.writableDatabase.execSQL(
            "CREATE TRIGGER ignore_update BEFORE UPDATE ON identities BEGIN SELECT RAISE(IGNORE); END",
        )
    }, saveFails = true)

    @Test
    fun shouldDropAnAnswerWhenTheMasternodeChanges() = exercise(null, verify, valid, votes = 0, duringCheck = {
        db.identityDao().upsert(row(identifierA).copy(masternodeProTxHash = hash.reversedArray()))
    })

    private fun exercise(
        raw: String?,
        initial: MasternodeRecordedVotingKeyUse,
        answer: MasternodeVotingKeyCheck? = null,
        after: MasternodeRecordedVotingKeyUse? = null,
        votes: Int,
        previousAddress: MasternodeVotingKeyAddress = addressA,
        duringCheck: (suspend () -> Unit)? = null,
        concurrentRecord: MasternodeVotingKeyCheck? = null,
        concurrentUse: MasternodeRecordedVotingKeyUse? = null,
        keepRecord: Boolean = false,
        saveFails: Boolean = false,
    ) = runBlocking<Unit> {
        val before = row(identifierA).copy(
            masternodeProTxHash = hash, votingKeyCheckRaw = raw, votingKeyCheckAddress = raw?.let { previousAddress.bytes },
        )
        db.identityDao().upsert(before)
        val record = answer?.let { MasternodeRecordedVotingKey(it, addressA) }
        val outcome = MasternodeVotingKeyCheckOutcome(true, if (keepRecord) null else record)
        val rules = RecordingRules(outcome, listOfNotNull(initial, concurrentUse, after))
        val expected = when {
            duringCheck == null -> answer ?: before.votingKeyCheck
            concurrentUse?.canVote == true && !keepRecord -> answer
            else -> concurrentRecord
        }
        val expectedRecord = expected?.let { MasternodeRecordedVotingKey(it, addressA) }
        var checks = 0
        var signed = 0
        val result = runCatching {
            withCheckedVotingKey(db, identityId, testnet, identifierA, rules, checkKey = { proTxHash, address ->
                assertArrayEquals(hash, proTxHash)
                assertEquals(addressA, address)
                checks++
                duringCheck?.invoke()
                answer ?: error("check failed")
            }) { proTxHash, address ->
                assertArrayEquals(hash, proTxHash)
                assertEquals(addressA, address)
                signed++
                assertEquals(expectedRecord, db.identityDao().getByIdentityId(identityId)!!.recordedVotingKey)
            }
        }
        assertEquals(votes, signed)
        assertEquals(if (initial.checkBeforeUse) 1 else 0, checks)
        assertEquals(before.recordedVotingKey to addressA, rules.usedWith.first())
        if (after != null) assertEquals(expectedRecord to addressA, rules.usedWith.last())
        when {
            votes == 1 -> result.getOrThrow()
            saveFails -> {
                assertTrue(result.exceptionOrNull() is MasternodeVotingKeyRefusedException)
                assertTrue(result.exceptionOrNull()!!.message.orEmpty().contains("could not be saved"))
            }
            initial == verify && answer == null -> assertEquals("check failed", result.exceptionOrNull()?.message)
            else -> assertTrue(result.exceptionOrNull() is MasternodeVotingKeyRefusedException)
        }
        if (concurrentRecord != null) {
            val concurrent = MasternodeRecordedVotingKey(concurrentRecord, addressA)
            assertEquals(concurrent to addressA, rules.usedWith[1])
            if (concurrentUse?.canVote == true) {
                assertEquals(MasternodeVotingKeySlot.SameKey(concurrent), rules.asked.single().third)
            }
            val revision = db.identityDao().getByIdentityId(identityId)!!.votingKeyCheckRevision
            assertEquals(if (concurrentUse?.canVote == true && !keepRecord) 2L else 1L, revision)
        }
        assertEquals(expected, db.identityDao().getByIdentityId(identityId)!!.votingKeyCheck)
    }

    private fun row(identifier: String?, network: Int = testnet) = IdentityEntity(
        identityId = identityId,
        identityType = "Masternode",
        votingPrivateKeyIdentifier = identifier,
        networkRaw = network,
    )

    /** Records what it was asked and returns [answer]; never decides anything itself. */
    private class RecordingRules(
        val answer: MasternodeVotingKeyCheckOutcome,
        val uses: List<MasternodeRecordedVotingKeyUse> = emptyList(),
        val siblingAnswer: MasternodeRecordedVotingKey? = null,
    ) : MasternodeVotingKeyRules {
        val asked = mutableListOf<Triple<MasternodeVotingKeyCheck, MasternodeVotingKeyAddress, MasternodeVotingKeySlot>>()
        val siblings = mutableListOf<Triple<MasternodeVotingKeyCheck, MasternodeVotingKeyAddress, MasternodeRecordedVotingKey?>>()
        val usedWith = mutableListOf<Pair<MasternodeRecordedVotingKey?, MasternodeVotingKeyAddress?>>()

        override fun outcome(
            check: MasternodeVotingKeyCheck,
            votingAddress: MasternodeVotingKeyAddress,
            slot: MasternodeVotingKeySlot,
        ): MasternodeVotingKeyCheckOutcome {
            asked += Triple(check, votingAddress, slot)
            return answer
        }

        override fun use(
            recorded: MasternodeRecordedVotingKey?,
            storedVotingAddress: MasternodeVotingKeyAddress?,
        ): MasternodeRecordedVotingKeyUse {
            usedWith += recorded to storedVotingAddress
            return uses.getOrNull(usedWith.lastIndex) ?: MasternodeRecordedVotingKeyUse(true, true)
        }

        override fun siblingRecord(
            loaded: MasternodeVotingKeyCheck,
            loadedAddress: MasternodeVotingKeyAddress,
            sibling: MasternodeRecordedVotingKey?,
        ): MasternodeRecordedVotingKey? {
            siblings += Triple(loaded, loadedAddress, sibling)
            return siblingAnswer
        }
    }
}
