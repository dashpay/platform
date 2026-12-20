package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyMap
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.RegistrationKeys
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.DashpayContactRequestEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayIgnoredSenderEntity
import org.dashfoundation.dashsdk.persistence.entities.DashpayPaymentEntity
import org.dashfoundation.dashsdk.persistence.entities.InvitationEntity
import org.dashfoundation.dashsdk.tokens.ContactInfoPublishOutcome
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressSupport
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressUpdate
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.InvitationPreview
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.Date

/**
 * The DashPay area's argument readers and result builders: every refusal is
 * a BridgeException naming the field, every result copies the SDK's value.
 */
class DashPayMarshalTest {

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

    /** Two own keys, as Rust gives them, at key ids 0 and 1. */
    private val ownRows = listOf(
        IdentityPubkey(0, KeyType.ECDSA_SECP256K1, KeyPurpose.AUTHENTICATION, SecurityLevel.MASTER, ByteArray(33) { 0x02 }),
        IdentityPubkey(1, KeyType.ECDSA_SECP256K1, KeyPurpose.AUTHENTICATION, SecurityLevel.HIGH, ByteArray(33) { 0x03 }),
    )

    /** A pair key's public key for [keyId], recognisable in the rows. */
    private fun pairKey(keyId: Int): ByteArray = ByteArray(33) { (0x40 + keyId).toByte() }

    @Test
    fun shouldAddTheClassicalDashPayPairAfterTheOwnKeysWhereAskedAndTaken() = runBlocking<Unit> {
        val stored = mutableListOf<Int>()
        val rows = DashPayMarshal.registrationRows(
            ownRows = ownRows,
            takesClassicalDashPayKeys = true,
            includeDashPayKeys = true,
        ) { keyId ->
            stored += keyId
            pairKey(keyId)
        }

        assertEquals(listOf(2, 3), stored)
        assertEquals(listOf(0, 1, 2, 3), rows.map { it.keyId })
        assertTrue(rows.take(2).zip(ownRows).all { (row, own) -> row.pubkeyBytes.contentEquals(own.pubkeyBytes) })
        val bounds = ContractBounds.SingleContractDocumentType(
            RegistrationKeys.DASHPAY_CONTRACT_ID,
            RegistrationKeys.DASHPAY_CONTACT_REQUEST_DOCUMENT_TYPE,
        )
        for ((row, purpose) in rows.drop(2).zip(listOf(KeyPurpose.ENCRYPTION, KeyPurpose.DECRYPTION))) {
            assertEquals(RegistrationKeys.DASHPAY_KEY_TYPE, row.keyType)
            assertEquals(purpose, row.purpose)
            assertEquals(SecurityLevel.MEDIUM, row.securityLevel)
            assertEquals(bounds, row.contractBounds)
            assertArrayEquals(pairKey(row.keyId), row.pubkeyBytes)
        }
    }

    @Test
    fun shouldRegisterTheOwnKeysOnlyWhenThePairIsNotAskedForOrNotTaken() = runBlocking<Unit> {
        for ((takes, include) in listOf(true to false, false to true, false to false)) {
            val rows = DashPayMarshal.registrationRows(
                ownRows = ownRows,
                takesClassicalDashPayKeys = takes,
                includeDashPayKeys = include,
            ) { fail("takes=$takes include=$include: no pair key may be derived"); ByteArray(0) }

            assertEquals("takes=$takes include=$include", listOf(0, 1), rows.map { it.keyId })
            assertTrue(rows.zip(ownRows).all { (row, own) -> row.pubkeyBytes.contentEquals(own.pubkeyBytes) })
        }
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
            mapOf("txid" to "ab".repeat(32), "feeDuffs" to "18446744073709551615"),
            DashPayMarshal.paymentSent(Dashpay.SendPaymentResult(ByteArray(32) { 0xab.toByte() }, -1L)),
        )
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
            outPointHex = "${"cd".repeat(32)}:1",
            rawOutPoint = ByteArray(36) { 0x0f },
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
                "outPointHex" to "${"cd".repeat(32)}:1",
                "rawOutPoint" to "0f".repeat(36),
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
