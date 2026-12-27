package org.dashfoundation.dashsdk.wallet

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Decoding of the JSON `rs-unified-sdk-jni/src/tracked_masternodes.rs`
 * copies a tracked masternode record and a locate result into, the role and
 * capability bit masks, and the derived properties Swift's
 * `MasternodeLocateMatch` has.
 */
@RunWith(RobolectricTestRunner::class)
class TrackedMasternodeCodecTest {
    private val proTxHashHex = (0 until 32).joinToString("") { "%02x".format(it) }

    private val record = """
        {"proTxHash":"$proTxHashHex","hasRegistration":false,"registrationHeight":0,
         "orderIndex":0,"typeIndex":0,"isEvonode":true,"revoked":false,"revocationReason":0,
         "status":3,"txCount":0,"collateralTxid":null,"collateralVout":0,
         "ownerKeyHash":null,"votingKeyHash":"${"dd".repeat(20)}","serviceAddress":"1.2.3.4:9999",
         "platformHttpPort":443,"ownerAddress":null,"votingAddress":"yVoting",
         "operatorPublicKey":"${"ee".repeat(48)}","platformNodeId":null,"payoutAddress":"yPayout",
         "operatorPseudoAddress":null,"platformNodeAddress":null,"operatorInWallet":false,
         "operatorAccountType":0,"operatorKeyIndex":0,"platformInWallet":false,
         "platformAccountType":0,"platformKeyIndex":0,"platformOwnershipChecked":false,
         "source":1,"label":null}
    """.trimIndent()

    private fun match(
        serviceAddress: String? = "\"1.2.3.4:9999\"",
        port: String = "443",
        roles: Int = 0,
        matchedBy: Int = 0,
        wallet: String = "null",
        tracked: Boolean = false,
    ) = """
        {"proTxHash":"$proTxHashHex","serviceAddress":$serviceAddress,"platformHttpPort":$port,
         "operatorPublicKey":"${"bb".repeat(48)}","votingKeyId":"${"cc".repeat(20)}",
         "platformNodeId":null,"isValid":true,"isEvonode":true,"matchedBy":$matchedBy,
         "matchedKeyRoles":$roles,"inWalletId":$wallet,"alreadyTracked":$tracked}
    """.trimIndent()

    private fun result(vararg matches: String, lookup: Int = 0, error: String = "null") =
        """{"matches":[${matches.joinToString(",")}],"platformLookup":$lookup,"platformError":$error}"""

    @Test
    fun shouldDecodeOneTrackedRecordAsTheListDecodesIt() {
        val node = MasternodeCodec.decodeOne(record)
        assertEquals(MasternodeSource.TRACKED, node.source)
        assertNull(node.label)
        assertNull(node.ownerKeyHash)
        assertEquals("yPayout", node.payoutAddress)
        assertTrue(node.isEvonode)
        assertEquals(3, node.status)
        assertEquals(node, MasternodeCodec.decodeList("[$record]").single())
    }

    @Test
    fun shouldShowTheProTxHashInDisplayOrder() {
        val node = MasternodeCodec.decodeOne(record)
        val displayOrder = (31 downTo 0).joinToString("") { "%02x".format(it) }
        assertEquals(displayOrder, node.proTxHashHex)
        assertEquals(displayOrder, MasternodeLocateCodec.decode(result(match())).matches.single().proTxHashHex)
    }

    @Test
    fun shouldDecodeEveryFieldOfAMatch() {
        val decoded = MasternodeLocateCodec.decode(
            result(
                match(roles = 0b10001, matchedBy = 2, wallet = "\"${"0a".repeat(32)}\"", tracked = true),
                lookup = 2,
            ),
        )
        assertEquals(MasternodePlatformLookup.DONE, decoded.platformLookup)
        assertNull(decoded.platformError)
        val found = decoded.matches.single()
        assertArrayEquals(ByteArray(32) { it.toByte() }, found.proTxHash)
        assertEquals("1.2.3.4:9999", found.serviceAddress)
        assertEquals(443, found.platformHttpPort)
        assertArrayEquals(ByteArray(48) { 0xbb.toByte() }, found.operatorPublicKey)
        assertArrayEquals(ByteArray(20) { 0xcc.toByte() }, found.votingKeyId)
        assertNull(found.platformNodeId)
        assertTrue(found.isValid)
        assertTrue(found.isEvonode)
        assertEquals(MasternodeLocatorMatchKind.KEY, found.matchedBy)
        assertEquals(listOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.OWNER_PAYOUT), found.matchedKeys)
        assertArrayEquals(ByteArray(32) { 0x0a }, found.inWalletId)
        assertTrue(found.alreadyTracked)
        assertEquals(found, MasternodeLocateCodec.decode(result(match(roles = 0b10001, matchedBy = 2, wallet = "\"${"0a".repeat(32)}\"", tracked = true))).matches.single())
    }

    @Test
    fun shouldDecodeAnEmptyResultAndAFailedPlatformStep() {
        val none = MasternodeLocateCodec.decode(result())
        assertTrue(none.matches.isEmpty())
        assertEquals(MasternodePlatformLookup.NOT_NEEDED, none.platformLookup)

        val failed = MasternodeLocateCodec.decode(result(match(), lookup = 3, error = "\"no node answered\""))
        assertEquals(MasternodePlatformLookup.UNAVAILABLE, failed.platformLookup)
        assertEquals("no node answered", failed.platformError)
        assertEquals(MasternodeLocatorMatchKind.PRO_TX_HASH, failed.matches.single().matchedBy)
        assertTrue(failed.matches.single().matchedKeys.isEmpty())
        assertNull(failed.matches.single().inWalletId)
    }

    /** As Swift: an outcome this build does not know reads as unavailable, a match kind as proTxHash. */
    @Test
    fun shouldReadUnknownDiscriminantsAsSwiftDoes() {
        val decoded = MasternodeLocateCodec.decode(result(match(matchedBy = 9), lookup = 9))
        assertEquals(MasternodePlatformLookup.UNAVAILABLE, decoded.platformLookup)
        assertEquals(MasternodeLocatorMatchKind.PRO_TX_HASH, decoded.matches.single().matchedBy)
    }

    @Test
    fun shouldKeepTheRoleDiscriminantsOfTheFfi() {
        assertEquals(
            listOf(0, 1, 2, 3, 4, 5),
            listOf(
                MasternodeKeyRole.OWNER,
                MasternodeKeyRole.VOTING,
                MasternodeKeyRole.OPERATOR,
                MasternodeKeyRole.PLATFORM_NODE,
                MasternodeKeyRole.OWNER_PAYOUT,
                MasternodeKeyRole.OPERATOR_PAYOUT,
            ).map { it.ffiValue },
        )
        assertEquals(6, MasternodeKeyRole.entries.size)
    }

    @Test
    fun shouldCarryRolesAsABitPerDiscriminant() {
        assertEquals(0, MasternodeKeyRole.mask(emptySet()))
        assertEquals(0b10001, MasternodeKeyRole.mask(setOf(MasternodeKeyRole.OWNER, MasternodeKeyRole.OWNER_PAYOUT)))
        assertEquals(0b111111, MasternodeKeyRole.mask(MasternodeKeyRole.entries.toSet()))
        assertEquals(MasternodeKeyRole.entries, MasternodeKeyRole.fromMask(0b111111))
        assertEquals(listOf(MasternodeKeyRole.VOTING), MasternodeKeyRole.fromMask(0b10))
        // A bit no role has names none.
        assertTrue(MasternodeKeyRole.fromMask(0b1000000).isEmpty())
    }

    /** As Swift: a verdict this build does not know reads as unverifiable, which is never a pass. */
    @Test
    fun shouldReadTheKeyCheckVerdictAsSwiftDoes() {
        assertEquals(
            listOf(0, 1, 2),
            listOf(
                MasternodeKeyVerification.MATCHES,
                MasternodeKeyVerification.DOES_NOT_MATCH,
                MasternodeKeyVerification.UNVERIFIABLE,
            ).map { it.ffiValue },
        )
        assertEquals(MasternodeKeyVerification.MATCHES, MasternodeKeyVerification.fromFfi(0))
        assertEquals(MasternodeKeyVerification.DOES_NOT_MATCH, MasternodeKeyVerification.fromFfi(1))
        assertEquals(MasternodeKeyVerification.UNVERIFIABLE, MasternodeKeyVerification.fromFfi(2))
        assertEquals(MasternodeKeyVerification.UNVERIFIABLE, MasternodeKeyVerification.fromFfi(9))
    }

    /** The bits are Rust's; this only names them. */
    @Test
    fun shouldNameTheCapabilityBitsRustWrites() {
        assertEquals(MasternodeCapabilities(false, false, false, false), MasternodeCapabilities.fromBits(0))
        assertEquals(MasternodeCapabilities(true, false, false, false), MasternodeCapabilities.fromBits(0b0001))
        assertEquals(MasternodeCapabilities(false, true, false, false), MasternodeCapabilities.fromBits(0b0010))
        assertEquals(MasternodeCapabilities(false, false, true, false), MasternodeCapabilities.fromBits(0b0100))
        assertEquals(MasternodeCapabilities(false, false, false, true), MasternodeCapabilities.fromBits(0b1000))
        assertEquals(MasternodeCapabilities(true, true, true, true), MasternodeCapabilities.fromBits(0b1111))
    }

    @Test
    fun shouldFormTheDapiAddressAsSwiftDoes() {
        fun only(json: String) = MasternodeLocateCodec.decode(result(json)).matches.single()

        val v4 = only(match())
        assertEquals("1.2.3.4", v4.serviceHost)
        assertEquals("https://1.2.3.4:443", v4.platformDapiAddress)

        val v6 = only(match(serviceAddress = "\"[2001:db8::1]:9999\""))
        assertEquals("[2001:db8::1]", v6.serviceHost)
        assertEquals("https://[2001:db8::1]:443", v6.platformDapiAddress)

        val noPort = only(match(port = "null"))
        assertNull(noPort.platformHttpPort)
        assertNull(noPort.platformDapiAddress)

        val noAddress = only(match(serviceAddress = null))
        assertNull(noAddress.serviceHost)
        assertNull(noAddress.platformDapiAddress)

        assertNull(only(match(serviceAddress = "\"[2001:db8::1\"")).serviceHost)
        assertEquals("host", only(match(serviceAddress = "\"host\"")).serviceHost)
        assertFalse(v4 == v6)
    }
}
