package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.tokens.ContactCodeKind
import org.dashfoundation.dashsdk.tokens.ContactInfoPublishOutcome
import org.dashfoundation.dashsdk.tokens.ContactRequestIntent
import org.dashfoundation.dashsdk.tokens.ContactRequestOutcome
import org.dashfoundation.dashsdk.tokens.MissingShieldedAddress
import org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressSupport
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressUpdate
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.InvitationPreview
import org.dashfoundation.dashsdk.tokens.ShownContactCode
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome
import org.dashfoundation.dashsdk.wallet.KeyExchangeRotation
import org.dashfoundation.dashsdk.wallet.LatestContactRequest
import org.dashfoundation.dashsdk.wallet.LatestContactRequests
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.Date

/**
 * The DashPay area's argument readers and result builders: every refusal is
 * a BridgeException naming the field, every result copies the SDK's value.
 */
class DashPayMarshalTest {
    private companion object {
        /** A txid in wire order (bytes 0x00 to 0x1f), as the Kotlin SDK hands it over. */
        val WIRE_TXID = ByteArray(32) { it.toByte() }

        /** [WIRE_TXID] in display order, as explorers and the payments list show it. */
        val DISPLAY_TXID = (31 downTo 0).joinToString("") { "%02x".format(it) }
    }

    private val owner = ByteArray(32) { 0x11 }
    private val contact = ByteArray(32) { 0x22 }

    private fun assertRefused(title: String, expected: String, block: () -> Unit) {
        try {
            block()
            fail("$title: expected a BridgeException")
        } catch (error: BridgeException) {
            assertEquals(title, expected, error.message)
        }
    }

    /** An `IdentityKey` with no bounds, budget or expiry, as JavaScript gives it. */
    private fun keyRow(keyId: Int, publicKey: String): JavaOnlyMap = JavaOnlyMap.of(
        "keyId", keyId.toDouble(),
        "keyType", 0.0,
        "purpose", 0.0,
        "securityLevel", 0.0,
        "publicKey", publicKey,
        "readOnly", false,
        "contractBounds", null,
        "totalBudget", null,
        "expiresAt", null,
    )

    @Test
    fun shouldReadEveryKeyRowFieldByFieldInTheOrderGiven() {
        val contractId = ByteArray(32) { 0x33 }
        val bounded = JavaOnlyMap.of(
            "keyId", 3.0,
            "keyType", 0.0,
            "purpose", 1.0,
            "securityLevel", 3.0,
            "publicKey", "03".repeat(33),
            "readOnly", true,
            "contractBounds", JavaOnlyMap.of(
                "kind", "singleContractDocumentType",
                "id", "33".repeat(32),
                "documentTypeName", "contactRequest",
            ),
            "totalBudget", "1000",
            "expiresAt", "1765000000000",
        )
        val args = JavaOnlyMap.of("keys", JavaOnlyArray.of(bounded, keyRow(0, "02".repeat(33))))

        assertEquals(
            listOf(
                IdentityPubkey(
                    keyId = 3,
                    keyType = KeyType.ECDSA_SECP256K1,
                    purpose = KeyPurpose.ENCRYPTION,
                    securityLevel = SecurityLevel.MEDIUM,
                    pubkeyBytes = ByteArray(33) { 0x03 },
                    readOnly = true,
                    contractBounds = ContractBounds.SingleContractDocumentType(contractId, "contactRequest"),
                    totalBudget = 1000L,
                    expiresAt = 1_765_000_000_000L,
                ),
                IdentityPubkey(
                    keyId = 0,
                    keyType = KeyType.ECDSA_SECP256K1,
                    purpose = KeyPurpose.AUTHENTICATION,
                    securityLevel = SecurityLevel.MASTER,
                    pubkeyBytes = ByteArray(33) { 0x02 },
                ),
            ),
            DashPayMarshal.claimKeys(args),
        )
    }

    @Test
    fun shouldReadAClaimsKeyRowsWithTheIdentitiesReader() {
        val rows = JavaOnlyArray.of(
            keyRow(0, "02".repeat(33)),
            keyRow(1, "03".repeat(33)).apply {
                putMap("contractBounds", JavaOnlyMap.of("kind", "singleContract", "id", "55".repeat(32)))
                putString("totalBudget", "7")
            },
        )

        assertEquals(
            IdentitiesMarshal.identityKeys(rows, "args.keys"),
            DashPayMarshal.claimKeys(JavaOnlyMap.of("keys", rows)),
        )
    }

    @Test
    fun shouldReadEachContractBoundsKind() {
        val id = "44".repeat(32)
        val expected = ByteArray(32) { 0x44 }
        for ((bounds, kind) in listOf(
            JavaOnlyMap.of("kind", "singleContract", "id", id) to ContractBounds.SingleContract(expected),
            JavaOnlyMap.of("kind", "contractGroup", "id", id) to ContractBounds.ContractGroup(expected),
        )) {
            val row = keyRow(0, "02".repeat(33)).apply { putMap("contractBounds", bounds) }
            val keys = DashPayMarshal.claimKeys(JavaOnlyMap.of("keys", JavaOnlyArray.of(row)))
            assertEquals(kind, keys.single().contractBounds)
        }
    }

    @Test
    fun shouldPassAnEmptyKeyListOnForTheSdkToJudge() {
        assertTrue(DashPayMarshal.claimKeys(JavaOnlyMap.of("keys", JavaOnlyArray.of())).isEmpty())
    }

    @Test
    fun shouldRefuseAKeyRowThatDoesNotConvertNamingTheField() {
        fun refused(title: String, expected: String, args: JavaOnlyMap) =
            assertRefused(title, expected) { DashPayMarshal.claimKeys(args) }
        fun withRow(row: JavaOnlyMap) = JavaOnlyMap.of("keys", JavaOnlyArray.of(row))

        refused("missing", "args.keys is missing", JavaOnlyMap.of())
        refused("not an array", "args.keys must be an array", JavaOnlyMap.of("keys", "[]"))
        refused("an element not an object", "args.keys[0] must be an object", JavaOnlyMap.of("keys", JavaOnlyArray.of(1.0)))
        refused(
            "an unknown key type",
            "args.keys[0].keyType is not a key type the Kotlin SDK knows",
            withRow(keyRow(0, "02").apply { putDouble("keyType", 99.0) }),
        )
        refused(
            "an unknown purpose",
            "args.keys[0].purpose is not a key purpose the Kotlin SDK knows",
            withRow(keyRow(0, "02").apply { putDouble("purpose", 99.0) }),
        )
        refused(
            "an unknown security level",
            "args.keys[0].securityLevel is not a security level the Kotlin SDK knows",
            withRow(keyRow(0, "02").apply { putDouble("securityLevel", 99.0) }),
        )
        refused("a key that is not hex", "args.keys[0].publicKey is not hex", withRow(keyRow(0, "zz")))
        refused(
            "readOnly missing",
            "args.keys[0].readOnly is missing",
            withRow(keyRow(0, "02").apply { putNull("readOnly") }),
        )
        refused(
            "an unknown bounds kind",
            "args.keys[0].contractBounds.kind must be singleContract, singleContractDocumentType or contractGroup",
            withRow(
                keyRow(0, "02").apply {
                    putMap("contractBounds", JavaOnlyMap.of("kind", "group", "id", "44".repeat(32)))
                },
            ),
        )
    }

    @Test
    fun shouldReadTheHiddenFlagOnlyAsABoolean() {
        assertTrue(DashPayMarshal.bool(JavaOnlyMap.of("hidden", true), "hidden", "args"))
        assertFalse(DashPayMarshal.bool(JavaOnlyMap.of("hidden", false), "hidden", "args"))
        assertRefused("missing", "args.hidden is missing") {
            DashPayMarshal.bool(JavaOnlyMap.of(), "hidden", "args")
        }
        assertRefused("null", "args.hidden is missing") {
            DashPayMarshal.bool(JavaOnlyMap.of("hidden", null), "hidden", "args")
        }
        assertRefused("a number", "args.hidden must be a boolean") {
            DashPayMarshal.bool(JavaOnlyMap.of("hidden", 1.0), "hidden", "args")
        }
        assertRefused("a string", "args.hidden must be a boolean") {
            DashPayMarshal.bool(JavaOnlyMap.of("hidden", "true"), "hidden", "args")
        }
        assertRefused("no object", "args.hidden is missing") {
            DashPayMarshal.bool(null, "hidden", "args")
        }
    }

    @Test
    fun shouldReadEachPaymentAddressUpdateAndKeepAnOmittedOne() {
        val map = JavaOnlyMap.of(
            "corePaymentAddress", JavaOnlyMap.of("action", "set", "bytes", "8C2222"),
            "platformPaymentAddress", JavaOnlyMap.of("action", "remove"),
            "shieldedAddress", JavaOnlyMap.of("action", "keep"),
        )
        val args = Args(map, "args")

        val set = DashPayMarshal.addressUpdate(map, args, "corePaymentAddress")
        assertTrue(set is DashPayPaymentAddressUpdate.Set)
        assertArrayEquals(byteArrayOf(0x8c.toByte(), 0x22, 0x22), (set as DashPayPaymentAddressUpdate.Set).bytes)
        assertEquals(DashPayPaymentAddressUpdate.Remove, DashPayMarshal.addressUpdate(map, args, "platformPaymentAddress"))
        assertEquals(DashPayPaymentAddressUpdate.Keep, DashPayMarshal.addressUpdate(map, args, "shieldedAddress"))

        val empty = JavaOnlyMap.of("corePaymentAddress", null)
        assertEquals(DashPayPaymentAddressUpdate.Keep, DashPayMarshal.addressUpdate(empty, Args(empty, "args"), "corePaymentAddress"))
    }

    @Test
    fun shouldRefuseABadPaymentAddressUpdateByName() {
        val rows = listOf(
            Triple("an unknown action", JavaOnlyMap.of("action", "clear"), "args.corePaymentAddress.action must be 'keep', 'set' or 'remove'"),
            Triple("set without bytes", JavaOnlyMap.of("action", "set"), "args.corePaymentAddress.bytes is missing"),
            Triple("bytes not hex", JavaOnlyMap.of("action", "set", "bytes", "zz"), "args.corePaymentAddress.bytes is not hex"),
            Triple("no action", JavaOnlyMap.of(), "args.corePaymentAddress.action is missing"),
        )
        for ((title, update, expected) in rows) {
            val map = JavaOnlyMap.of("corePaymentAddress", update)
            assertRefused(title, expected) { DashPayMarshal.addressUpdate(map, Args(map, "args"), "corePaymentAddress") }
        }
        val notObject = JavaOnlyMap.of("corePaymentAddress", "set")
        assertRefused("not an object", "args.corePaymentAddress must be an object") {
            DashPayMarshal.addressUpdate(notObject, Args(notObject, "args"), "corePaymentAddress")
        }
    }

    @Test
    fun shouldReadThePaymentAddressKind() {
        assertEquals(DashPayPaymentAddressKind.CORE, DashPayMarshal.addressKind("core", "kind"))
        assertEquals(DashPayPaymentAddressKind.PLATFORM, DashPayMarshal.addressKind("platform", "kind"))
        assertEquals(DashPayPaymentAddressKind.SHIELDED, DashPayMarshal.addressKind("shielded", "kind"))
        assertRefused("unknown", "kind must be 'core', 'platform' or 'shielded'") {
            DashPayMarshal.addressKind("Core", "kind")
        }
    }

    @Test
    fun shouldNameEveryContactInfoOutcomeAsTheContractDoes() {
        assertEquals("published", DashPayMarshal.contactInfoOutcome(ContactInfoPublishOutcome.PUBLISHED))
        assertEquals(
            "deferredUntilTwoContacts",
            DashPayMarshal.contactInfoOutcome(ContactInfoPublishOutcome.DEFERRED_UNTIL_TWO_CONTACTS),
        )
        assertEquals("skippedWatchOnly", DashPayMarshal.contactInfoOutcome(ContactInfoPublishOutcome.SKIPPED_WATCH_ONLY))
    }

    @Test
    fun shouldCopyTheSupportReadinessAndPaymentResult() {
        assertEquals(
            mapOf("core" to true, "platform" to false, "shielded" to true),
            DashPayMarshal.paymentAddressSupport(DashPayPaymentAddressSupport(core = true, platform = false, shielded = true)),
        )
        assertEquals(
            mapOf(
                "privatePaymentsRestored" to false,
                "privateStoreRead" to true,
                "unresolvedPrivatePayment" to true,
                "privatePaymentsRestoreFailed" to false,
            ),
            DashPayMarshal.readiness(
                Dashpay.PrivateContactReadiness(
                    privatePaymentsRestored = false,
                    privateStoreRead = true,
                    unresolvedPrivatePayment = true,
                    privatePaymentsRestoreFailed = false,
                ),
            ),
        )
        // A fee above Long.MAX_VALUE is Rust's u64, written unsigned.
        assertEquals(
            mapOf("txid" to DISPLAY_TXID, "feeDuffs" to "18446744073709551615"),
            DashPayMarshal.paymentSent(Dashpay.SendPaymentResult(WIRE_TXID, -1L)),
        )
    }

    @Test
    fun shouldNameEveryContactRequestRouteAsTheContractDoes() {
        assertEquals(
            mapOf(
                Dashpay.ContactRequestRoute.CLASSICAL to "classical",
                Dashpay.ContactRequestRoute.KEY_EXCHANGE to "keyExchange",
                Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING to "keyExchangeKeysMissing",
                Dashpay.ContactRequestRoute.CLASSICAL_KEYS_MISSING to "classicalKeysMissing",
            ),
            Dashpay.ContactRequestRoute.entries.associateWith(DashPayMarshal::contactRequestRoute),
        )
    }

    /** One paid for now and one sent before must never be told as each other. */
    @Test
    fun shouldTellARequestPaidForNowFromOneSentBefore() {
        assertEquals(
            mapOf(
                KeyExchangeRequestOutcome.SENT to "sent",
                KeyExchangeRequestOutcome.ALREADY_SENT to "alreadySent",
            ),
            KeyExchangeRequestOutcome.entries.associateWith(DashPayMarshal::keyExchangeRequestOutcome),
        )
    }

    /** A rotation pays again, so a word that is neither is refused, never taken for one of them. */
    @Test
    fun shouldWriteAShownContactCodeWithWhatTheWalletSaysOfIt() {
        val shown = ShownContactCode("dash:?du=bob&dapk=x", ContactCodeKind.KEY_EXCHANGE_REQUEST, 4_294_967_295, true)
        assertEquals(
            mapOf(
                "code" to "dash:?du=bob&dapk=x",
                "kind" to "keyExchangeRequest",
                "validUntil" to 4_294_967_295.0,
                "recorded" to true,
            ),
            DashPayMarshal.shownContactCode(shown),
        )
        val older = DashPayMarshal.shownContactCode(shown.copy(kind = ContactCodeKind.OLDER_REQUEST, recorded = false))
        assertEquals("olderRequest", older["kind"])
        assertEquals(false, older["recorded"])
    }

    @Test
    fun shouldTellTheProofOfARequestFromACodeApartFromOneThatCouldNotBeRead() {
        for (hasProof in listOf(true, false, null)) {
            assertEquals(
                mapOf("outcome" to "sent", "hasContactCodeProof" to hasProof),
                DashPayMarshal.keyExchangeRequestFromCode(KeyExchangeRequestOutcome.SENT, hasProof),
            )
        }
    }

    @Test
    fun `should read the intents of the older sends and name their outcomes`() {
        assertEquals(ContactRequestIntent.FIRST, DashPayMarshal.contactRequestIntent("first", "args.intent"))
        assertEquals(ContactRequestIntent.AGAIN, DashPayMarshal.contactRequestIntent("again", "args.intent"))
        for (unknown in listOf("", "rotation")) {
            assertThrows(BridgeException::class.java) { DashPayMarshal.contactRequestIntent(unknown, "args.intent") }
        }
        assertEquals(
            mapOf(ContactRequestOutcome.SENT to "sent", ContactRequestOutcome.ALREADY_SENT to "alreadySent"),
            ContactRequestOutcome.entries.associateWith(DashPayMarshal::contactRequestOutcome),
        )
    }

    @Test
    fun `should read whether an older request gives a shielded address and refuse another word`() {
        val read = { choice: String? -> DashPayMarshal.shieldedAddressChoice(choice, "args.shieldedAddress") }
        assertEquals(ShieldedAddressChoice.GIVE, read(null))
        assertEquals(ShieldedAddressChoice.GIVE, read("give"))
        assertEquals(ShieldedAddressChoice.LEAVE_OUT, read("leaveOut"))
        for (unknown in listOf("", "leave_out")) assertThrows(BridgeException::class.java) { read(unknown) }
    }

    @Test
    fun shouldGiveWhyAnOlderRequestCarriesNoShieldedAddressBesideItsOutcome() {
        val names = MissingShieldedAddress.Reason.entries.associateWith {
            DashPayMarshal.missingShieldedAddress(MissingShieldedAddress(it, isExpected = false))["reason"]
        }
        assertEquals(
            mapOf(
                MissingShieldedAddress.Reason.NETWORK_DOES_NOT_CARRY_IT to "networkDoesNotCarryIt",
                MissingShieldedAddress.Reason.BUILT_WITHOUT_SHIELDED to "builtWithoutShielded",
                MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP to "shieldedNotSetUp",
                MissingShieldedAddress.Reason.IDENTITY_NOT_PROVED to "identityNotProved",
                MissingShieldedAddress.Reason.IDENTITY_CHANGED to "identityChanged",
                MissingShieldedAddress.Reason.NO_SHIELDED_ACCOUNT to "noShieldedAccount",
                MissingShieldedAddress.Reason.NOT_WANTED to "notWanted",
            ),
            names,
        )
        for (isExpected in listOf(true, false)) {
            val missing = MissingShieldedAddress(MissingShieldedAddress.Reason.SHIELDED_NOT_SET_UP, isExpected)
            val given = mapOf("reason" to "shieldedNotSetUp", "isExpected" to isExpected)
            assertEquals(
                mapOf("outcome" to "sent", "missingShieldedAddress" to given),
                DashPayMarshal.contactRequestResult(ContactRequestOutcome.SENT, missing),
            )
            assertEquals(
                mapOf("missingShieldedAddress" to given),
                DashPayMarshal.acceptedContactRequest(missing),
            )
        }
        assertEquals(
            mapOf("outcome" to "alreadySent", "missingShieldedAddress" to null),
            DashPayMarshal.contactRequestResult(ContactRequestOutcome.ALREADY_SENT, null),
        )
        assertEquals(mapOf("missingShieldedAddress" to null), DashPayMarshal.acceptedContactRequest(null))
    }

    @Test
    fun shouldReadTheTwoIntentsAndRefuseAnyOtherWord() {
        assertEquals(KeyExchangeRequestIntent.FIRST, DashPayMarshal.keyExchangeRequestIntent("first", "args.intent"))
        assertEquals(KeyExchangeRequestIntent.ROTATION, DashPayMarshal.keyExchangeRequestIntent("rotation", "args.intent"))
        for (word in listOf("", "First", "ROTATION", "second")) {
            try {
                DashPayMarshal.keyExchangeRequestIntent(word, "args.intent")
                fail("'$word' was taken for an intent")
            } catch (refusal: BridgeException) {
                assertEquals("args.intent must be 'first' or 'rotation'", refusal.message)
            }
        }
    }

    /** Every counter of a read through a key exchange, each its own value, so none can take another's place. */
    @Test
    fun shouldWriteEveryCounterOfAKeyExchangeReadUnderItsOwnName() {
        assertEquals(
            mapOf(
                "newRequestCount" to 1.0,
                // Rust's u64 above Long.MAX_VALUE, written unsigned.
                "entriesRead" to "18446744073709551615",
                "requestsOpened" to "3",
                "requestsRejected" to "4",
                "entriesNotYet" to "5",
                "entriesNotServed" to "6",
                "bucketsReadCount" to 7.0,
                "identitiesWaitingCount" to 8.0,
                "unpersistedIdentityCount" to 9.0,
                "identitiesReplacedCount" to 10.0,
                "wrappingKeyUnavailable" to true,
                "disposition" to "blocked",
            ),
            DashPayMarshal.keyExchangeSync(
                Dashpay.KeyExchangeContactSyncResult(
                    newRequestCount = 1,
                    entriesRead = -1,
                    requestsOpened = 3,
                    requestsRejected = 4,
                    entriesNotYet = 5,
                    entriesNotServed = 6,
                    bucketsReadCount = 7,
                    identitiesWaitingCount = 8,
                    unpersistedIdentityCount = 9,
                    identitiesReplacedCount = 10,
                    wrappingKeyUnavailable = true,
                    disposition = Dashpay.KeyExchangeReadDisposition.BLOCKED,
                ),
            ),
        )
    }

    @Test
    fun shouldWriteWhetherAKeyExchangeReadIsCompleteByName() {
        assertEquals(
            mapOf(
                Dashpay.KeyExchangeReadDisposition.COMPLETE to "complete",
                Dashpay.KeyExchangeReadDisposition.BLOCKED to "blocked",
                Dashpay.KeyExchangeReadDisposition.READ_AGAIN to "readAgain",
            ),
            Dashpay.KeyExchangeReadDisposition.entries.associateWith(DashPayMarshal::keyExchangeReadDisposition),
        )
    }

    /** Only `possible` offers a rotation, so no other answer may be written as it. */
    @Test
    fun shouldWriteHowTheLatestRequestsWentAndWhetherARotationCanFollow() {
        assertEquals(
            mapOf(
                LatestContactRequest.NONE to "none",
                LatestContactRequest.OLDER_TYPE to "olderType",
                LatestContactRequest.KEY_EXCHANGE to "keyExchange",
            ),
            LatestContactRequest.entries.associateWith(DashPayMarshal::latestContactRequest),
        )
        assertEquals(
            mapOf(
                KeyExchangeRotation.POSSIBLE to "possible",
                KeyExchangeRotation.NOTHING_TO_FOLLOW to "nothingToFollow",
                KeyExchangeRotation.EARLIER_UNSETTLED to "earlierUnsettled",
                KeyExchangeRotation.REFERENCES_USED_UP to "referencesUsedUp",
                KeyExchangeRotation.NOT_READ_YET to "notReadYet",
            ),
            KeyExchangeRotation.entries.associateWith(DashPayMarshal::keyExchangeRotation),
        )
        assertEquals(
            mapOf("sent" to "keyExchange", "received" to "olderType", "rotation" to "earlierUnsettled"),
            DashPayMarshal.latestContactRequests(
                LatestContactRequests(
                    sent = LatestContactRequest.KEY_EXCHANGE,
                    received = LatestContactRequest.OLDER_TYPE,
                    rotation = KeyExchangeRotation.EARLIER_UNSETTLED,
                ),
            ),
        )
    }

    /** An identity in the wrong list would be said to have been read when it was not. */
    @Test
    fun shouldWriteEachIdentityAReadMissedInItsOwnList() {
        assertEquals(
            mapOf(
                "failedIdentityIds" to listOf("11".repeat(32), "22".repeat(32)),
                "degradedIdentityIds" to listOf("33".repeat(32)),
                "unpersistedIdentityIds" to emptyList<String>(),
                "identitiesAttempted" to 4.0,
                "complete" to false,
                "reachedNone" to true,
            ),
            DashPayMarshal.contactRequestSync(
                Dashpay.ContactSyncReport(
                    attemptedCount = 4,
                    isComplete = false,
                    reachedNone = true,
                    failedIdentities = listOf(owner, contact),
                    degradedIdentities = listOf(ByteArray(32) { 0x33 }),
                    unpersistedIdentities = emptyList(),
                ),
            ),
        )
    }

    /**
     * The Kotlin SDK returns a sent payment's txid in wire order, while the
     * payments list (`refreshDashPayPayments`) and block explorers name the
     * transaction in display order: the result must use the same order, or
     * the payment cannot be found in either.
     */
    @Test
    fun shouldWriteASentPaymentTxidInTheOrderThePaymentsListUses() {
        val sent = DashPayMarshal.paymentSent(Dashpay.SendPaymentResult(WIRE_TXID, 22_600L))
        val listed = DashPayMarshal.payments(
            """[{"counterpartyId":"${"33".repeat(32)}","amountDuffs":1000000,"direction":0,"status":0,"txid":"$DISPLAY_TXID"}]""",
        )
        assertEquals(DISPLAY_TXID, sent["txid"])
        assertEquals(listed.single()["txid"], sent["txid"])
    }

    @Test
    fun shouldReadThePaymentsJsonInItsOrderWithEveryField() {
        val json = """[{"counterpartyId":"${"22".repeat(32)}","amountDuffs":150000,"direction":0,"status":1,""" +
            """"txid":"${"ab".repeat(32)}","memo":"lunch"},""" +
            """{"counterpartyId":"${"33".repeat(32)}","amountDuffs":5,"direction":1,"status":0,"txid":"cd"}]"""
        assertEquals(
            listOf(
                mapOf(
                    "counterpartyIdentityId" to "22".repeat(32),
                    "amountDuffs" to "150000",
                    "direction" to 0,
                    "status" to 1,
                    "txid" to "ab".repeat(32),
                    "memo" to "lunch",
                ),
                mapOf(
                    "counterpartyIdentityId" to "33".repeat(32),
                    "amountDuffs" to "5",
                    "direction" to 1,
                    "status" to 0,
                    "txid" to "cd",
                    "memo" to null,
                ),
            ),
            DashPayMarshal.payments(json),
        )
        assertEquals(emptyList<Map<String, Any?>>(), DashPayMarshal.payments("[]"))
    }

    @Test
    fun shouldGiveTheFieldsTheKotlinPreviewLacksAsNull() {
        val preview = InvitationPreview(
            structurallyValid = true,
            isInstant = false,
            hasInviter = true,
            inviterUsername = "alice",
            amountDuffs = 0,
            expiryUnix = -1,
        )
        assertEquals(
            mapOf(
                "structurallyValid" to true,
                "isInstant" to false,
                "hasInviter" to true,
                "inviterUsername" to "alice",
                "amountDuffs" to "0",
                "expiryUnix" to "4294967295",
                "inviterDisplayName" to null,
                "inviterAvatarUrl" to null,
            ),
            DashPayMarshal.invitationPreview(preview),
        )
    }

    @Test
    fun shouldCopyAContactRequestRowWithItsU32sUnsigned() {
        val row = DashpayContactRequestEntity(
            networkRaw = 1,
            ownerIdentityId = owner,
            contactIdentityId = contact,
            isOutgoing = false,
            senderKeyIndex = 4,
            recipientKeyIndex = 5,
            accountReference = -1,
            encryptedPublicKey = ByteArray(96),
            autoAcceptProof = byteArrayOf(0x01, 0x02),
            coreHeightCreatedAt = 1_200_000,
            createdAtMillis = 1_765_000_000_000L,
            paymentChannelBroken = true,
            contactAlias = "Bob",
            contactHidden = true,
            contactAccountLabel = "Main",
        )
        assertEquals(
            mapOf(
                "ownerIdentityId" to "11".repeat(32),
                "contactIdentityId" to "22".repeat(32),
                "isOutgoing" to false,
                "senderKeyIndex" to 4.0,
                "recipientKeyIndex" to 5.0,
                "accountReference" to 4_294_967_295.0,
                "coreHeightCreatedAt" to 1_200_000.0,
                "createdAtMillis" to "1765000000000",
                "autoAcceptProof" to "0102",
                "paymentChannelBroken" to true,
                "contactAlias" to "Bob",
                "contactNote" to null,
                "contactHidden" to true,
                "contactAccountLabel" to "Main",
            ),
            DashPayMarshal.contactRequest(row),
        )
    }

    @Test
    fun shouldCopyIgnoredSenderPaymentAndInvitationRows() {
        val at = Date(1_765_000_000_123L)
        assertEquals(
            mapOf("ownerIdentityId" to "11".repeat(32), "ignoredSenderId" to "22".repeat(32), "ignoredAtMs" to "1765000000123"),
            DashPayMarshal.ignoredSender(DashpayIgnoredSenderEntity(1, owner, contact, at)),
        )
        assertEquals(
            mapOf(
                "ownerIdentityId" to "11".repeat(32),
                "counterpartyIdentityId" to "22".repeat(32),
                "amountDuffs" to "150000",
                "direction" to 1,
                "status" to 2,
                "txid" to "ab".repeat(32),
                "memo" to null,
                "createdAtMs" to "1765000000123",
            ),
            DashPayMarshal.storedPayment(
                DashpayPaymentEntity(1, owner, contact, 150_000L, 1, 2, "ab".repeat(32), createdAt = at),
            ),
        )
        val invitation = InvitationEntity(
            outPointHex = "$DISPLAY_TXID:1",
            // The txid in wire order, then vout 0xFFFFFFFE little-endian.
            rawOutPoint = WIRE_TXID + byteArrayOf(0xfe.toByte(), 0xff.toByte(), 0xff.toByte(), 0xff.toByte()),
            walletId = owner,
            fundingIndexRaw = 3,
            amountDuffs = 120_000L,
            expiryUnix = -2,
            createdAtSecs = 1_765_000_000,
            hasInviter = true,
            statusRaw = 2,
            reclaimInFlight = true,
        )
        assertEquals(
            mapOf(
                "outPointHex" to "$DISPLAY_TXID:1",
                "outPointTxid" to DISPLAY_TXID,
                "outPointVout" to 4294967294.0,
                "walletId" to "11".repeat(32),
                "fundingIndex" to 3.0,
                "amountDuffs" to "120000",
                "expiryUnix" to "4294967294",
                "createdAtSecs" to "1765000000",
                "hasInviter" to true,
                "status" to 2,
                "reclaimInFlight" to true,
            ),
            DashPayMarshal.invitation(invitation),
        )
    }
}
