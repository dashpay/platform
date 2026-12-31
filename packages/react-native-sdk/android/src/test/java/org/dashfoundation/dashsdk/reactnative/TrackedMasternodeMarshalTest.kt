package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.MasternodeCapabilities
import org.dashfoundation.dashsdk.wallet.MasternodeKeyRole
import org.dashfoundation.dashsdk.wallet.MasternodeKeyVerification
import org.dashfoundation.dashsdk.wallet.MasternodeLocateMatch
import org.dashfoundation.dashsdk.wallet.MasternodeLocateResult
import org.dashfoundation.dashsdk.wallet.MasternodeLocatorMatchKind
import org.dashfoundation.dashsdk.wallet.MasternodePlatformLookup
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The tracked masternode conversions and argument readers of the sync area
 * ([SyncResults], [SyncArgs]): the names `src/sync.ts` declares, every field
 * of each shape, and refusals that name the argument and never its value.
 */
class TrackedMasternodeMarshalTest {

    private val roleNames = listOf("owner", "voting", "operator", "platformNode", "ownerPayout", "operatorPayout")

    @Test
    fun `should name every key role as the contract does and read each name back`() {
        assertEquals(roleNames, MasternodeKeyRole.entries.map(SyncResults::keyRoleName))
        for (role in MasternodeKeyRole.entries) {
            assertEquals(role, SyncArgs.keyRole(SyncResults.keyRoleName(role), "role"))
        }
    }

    @Test
    fun `should refuse a role name it does not know by the field, never by the value`() {
        val refusal = "args.role must be one of 'owner', 'voting', 'operator', 'platformNode', " +
            "'ownerPayout', 'operatorPayout'"
        for (text in listOf("transfer", "OWNER", "", "cVpF924EspNh8KjYsfhgY96mmxvT6DgdWiTYMtMjuM74hJaU5psW")) {
            try {
                SyncArgs.keyRole(text, "args.role")
                fail("expected a refusal")
            } catch (error: BridgeException) {
                assertEquals(refusal, error.message)
            }
        }
    }

    @Test
    fun `should read a list of role names as a set, and refuse what is not a role name by its index`() {
        assertEquals(
            setOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.OWNER_PAYOUT),
            SyncArgs.keyRoles(JavaOnlyArray.of("ownerPayout", "owner", "owner"), "roles"),
        )
        assertEquals(emptySet<MasternodeKeyRole>(), SyncArgs.keyRoles(JavaOnlyArray(), "roles"))
        assertRefused("roles is missing") { SyncArgs.keyRoles(null, "roles") }
        assertRefused("roles[1] must be a string") { SyncArgs.keyRoles(JavaOnlyArray.of("owner", 4.0), "roles") }
        assertRefused("roles[0] must be a string") { SyncArgs.keyRoles(JavaOnlyArray.of(null, "owner"), "roles") }
        assertRefused("roles[1] must be one of 'owner'") { SyncArgs.keyRoles(JavaOnlyArray.of("owner", "payout"), "roles") }
    }

    @Test
    fun `should name the match kinds, the Platform lookup outcomes and the key verdicts as the contract does`() {
        assertEquals(
            listOf("proTxHash", "serviceAddress", "key"),
            MasternodeLocatorMatchKind.entries.map(SyncResults::matchKindName),
        )
        assertEquals(
            listOf("notNeeded", "notRequested", "done", "unavailable"),
            MasternodePlatformLookup.entries.map(SyncResults::platformLookupName),
        )
        assertEquals(
            listOf("matches", "doesNotMatch", "unverifiable"),
            MasternodeKeyVerification.entries.map(SyncResults::keyVerificationName),
        )
    }

    @Test
    fun `should convert a locate match field for field with the iOS names`() {
        val match = MasternodeLocateMatch(
            proTxHash = ByteArray(32) { it.toByte() },
            serviceAddress = "192.0.2.7:19999",
            platformHttpPort = 1443,
            operatorPublicKey = ByteArray(48) { 0x9a.toByte() },
            votingKeyId = ByteArray(20) { 0x34 },
            platformNodeId = ByteArray(20) { 0xbc.toByte() },
            isValid = true,
            isEvonode = true,
            matchedBy = MasternodeLocatorMatchKind.KEY,
            matchedKeys = listOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.VOTING),
            inWalletId = ByteArray(32) { 0xaa.toByte() },
            alreadyTracked = false,
        )

        assertEquals(
            mapOf(
                // Wire order, as the record's proTxHash: not reversed.
                "proTxHash" to (0..31).joinToString("") { "%02x".format(it) },
                "serviceAddress" to "192.0.2.7:19999",
                "platformHTTPPort" to 1443.0,
                "operatorPublicKey" to "9a".repeat(48),
                "votingKeyId" to "34".repeat(20),
                "platformNodeId" to "bc".repeat(20),
                "isValid" to true,
                "isEvonode" to true,
                "matchedBy" to "key",
                "matchedKeys" to listOf("owner", "voting"),
                "inWalletId" to "aa".repeat(32),
                "alreadyTracked" to false,
            ),
            SyncResults.locateMatch(match),
        )
    }

    @Test
    fun `should keep every field of a locate match that has no value, as null`() {
        val match = MasternodeLocateMatch(
            proTxHash = ByteArray(32) { 0x12 },
            serviceAddress = null,
            platformHttpPort = null,
            operatorPublicKey = ByteArray(48),
            votingKeyId = ByteArray(20),
            platformNodeId = null,
            isValid = false,
            isEvonode = false,
            matchedBy = MasternodeLocatorMatchKind.PRO_TX_HASH,
            matchedKeys = emptyList(),
            inWalletId = null,
            alreadyTracked = true,
        )
        val row = SyncResults.locateMatch(match)

        // Every field of `NativeMasternodeLocateMatch`, none more: a field
        // without a value is present and null, not left out.
        assertEquals(12, row.size)
        for (field in listOf("serviceAddress", "platformHTTPPort", "platformNodeId", "inWalletId")) {
            assertTrue("$field should be present", row.containsKey(field))
            assertEquals(null, row[field])
        }
        assertEquals(emptyList<String>(), row["matchedKeys"])
        assertEquals("proTxHash", row["matchedBy"])
        assertEquals(false, row["isValid"])
        assertEquals(true, row["alreadyTracked"])
    }

    @Test
    fun `should convert a locate result with its matches in order, the lookup outcome and its reason`() {
        fun match(seed: Int) = MasternodeLocateMatch(
            ByteArray(32) { seed.toByte() }, null, null, ByteArray(48), ByteArray(20), null,
            isValid = true, isEvonode = false, matchedBy = MasternodeLocatorMatchKind.SERVICE_ADDRESS,
            matchedKeys = emptyList(), inWalletId = null, alreadyTracked = false,
        )
        val failed = SyncResults.locateResult(
            MasternodeLocateResult(listOf(match(1), match(2)), MasternodePlatformLookup.UNAVAILABLE, "no available addresses"),
        )

        assertEquals(setOf("matches", "platformLookup", "platformError"), failed.keys)
        assertEquals(
            listOf("01".repeat(32), "02".repeat(32)),
            (failed["matches"] as List<*>).map { (it as Map<*, *>)["proTxHash"] },
        )
        assertEquals("unavailable", failed["platformLookup"])
        assertEquals("no available addresses", failed["platformError"])

        val none = SyncResults.locateResult(MasternodeLocateResult(emptyList(), MasternodePlatformLookup.NOT_REQUESTED, null))
        assertEquals(emptyList<Any?>(), none["matches"])
        assertEquals("notRequested", none["platformLookup"])
        assertTrue(none.containsKey("platformError"))
        assertEquals(null, none["platformError"])
    }

    @Test
    fun `should copy the capabilities the SDK reports, deriving none`() {
        assertEquals(
            mapOf("canWithdraw" to true, "canVote" to false, "canUpdateService" to true, "identifiesPlatformNode" to false),
            SyncResults.capabilities(
                MasternodeCapabilities(
                    canWithdraw = true,
                    canVote = false,
                    canUpdateService = true,
                    identifiesPlatformNode = false,
                ),
            ),
        )
        val none = SyncResults.capabilities(MasternodeCapabilities(false, false, false, false))
        assertFalse(none.values.any { it == true })
        assertEquals(4, none.size)
    }

    /**
     * What a host branches on after `trackedMasternodeWithdraw` rejects: the
     * wallet's code and Rust's delivery class, as they came. Only `notSent`
     * may be tried again; nothing is defaulted to it.
     */
    @Test
    fun `should pass the outcome of a tracked masternode withdrawal on with its code and delivery class`() {
        // The withdrawal may have executed.
        val unconfirmed = ErrorInfo.of(wallet(WITHDRAWAL_UNCONFIRMED, "withdrawal unconfirmed", MAYBE_SENT))
        assertEquals("wallet", unconfirmed.domain)
        assertEquals(WITHDRAWAL_UNCONFIRMED, unconfirmed.code)
        assertEquals("maybeSent", unconfirmed.delivery)
        assertFalse(unconfirmed.retryable)

        // A key that is not the role's key of the masternode: refused before anything is
        // sent, and not retryable (the same call cannot succeed).
        val mismatch = ErrorInfo.of(wallet(INVALID_PARAMETER, "the key does not match", NOT_SENT))
        assertEquals(INVALID_PARAMETER, mismatch.code)
        assertEquals("notSent", mismatch.delivery)
        assertFalse(mismatch.retryable)

        // The retry flag crosses as Rust set it, for a not-sent failure that is retryable.
        assertTrue(ErrorInfo.of(wallet(INVALID_PARAMETER, "busy", NOT_SENT, retryable = true)).retryable)

        // Text that is not a key: the same code, and no class at all.
        val unreadable = ErrorInfo.of(wallet(INVALID_PARAMETER, "not a private key", UNKNOWN))
        assertEquals(INVALID_PARAMETER, unreadable.code)
        assertEquals(null, unreadable.delivery)
        assertFalse(unreadable.retryable)

        // The unconfirmed error without a class is not read as not sent either.
        assertEquals(null, ErrorInfo.of(wallet(WITHDRAWAL_UNCONFIRMED, "withdrawal unconfirmed", UNKNOWN)).delivery)
    }

    /** The codes a search and a key check reject with. */
    @Test
    fun `should pass the codes of a search before the list synced and of an unknown masternode on`() {
        val listUnavailable = ErrorInfo.of(wallet(MASTERNODE_LIST_UNAVAILABLE, "the masternode list is not available", UNKNOWN))
        assertEquals(ErrorInfo("wallet", MASTERNODE_LIST_UNAVAILABLE, null, null, null, false, listUnavailable.message), listUnavailable)

        val notFound = ErrorInfo.of(wallet(NOT_FOUND, "no masternode with this proTxHash", UNKNOWN))
        assertEquals("wallet", notFound.domain)
        assertEquals(NOT_FOUND, notFound.code)
    }

    private fun wallet(code: Int, message: String, delivery: Int, retryable: Boolean = false): DashSdkError =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, message, 0, 0, delivery, retryable),
        )

    private companion object {
        // `PlatformWalletFFIResultCode` values.
        const val INVALID_PARAMETER = 2
        const val WITHDRAWAL_UNCONFIRMED = 42
        const val MASTERNODE_LIST_UNAVAILABLE = 46
        const val NOT_FOUND = 98

        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NOT_SENT = 1
        const val MAYBE_SENT = 2
        const val UNKNOWN = 4
    }

    private fun assertRefused(expected: String, block: () -> Unit) {
        try {
            block()
            fail("expected a refusal: $expected")
        } catch (error: BridgeException) {
            assertTrue("${error.message} should start with $expected", error.message.orEmpty().startsWith(expected))
        }
    }
}
