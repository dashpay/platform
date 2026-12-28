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
 * Decoding of the JSON `rs-unified-sdk-jni/src/masternodes.rs` copies the
 * masternode list and withdrawal keys into, and the derived properties
 * Swift's `MasternodeWithdrawalKeys` has.
 */
@RunWith(RobolectricTestRunner::class)
class MasternodeCodecTest {
    private val row = """
        {"proTxHash":"${"aa".repeat(32)}","hasRegistration":true,"registrationHeight":4294967295,
         "orderIndex":1,"typeIndex":2,"isEvonode":true,"revoked":false,"revocationReason":0,
         "status":3,"txCount":4,"collateralTxid":null,"collateralVout":0,
         "ownerKeyHash":"${"cc".repeat(20)}","votingKeyHash":null,"serviceAddress":"1.2.3.4:9999",
         "platformHttpPort":443,"ownerAddress":"yOwner","votingAddress":null,
         "operatorPublicKey":null,"platformNodeId":"${"11".repeat(20)}","payoutAddress":null,
         "operatorPseudoAddress":null,"platformNodeAddress":null,"operatorInWallet":false,
         "operatorAccountType":10,"operatorKeyIndex":0,"platformInWallet":true,
         "platformAccountType":11,"platformKeyIndex":5,"platformOwnershipChecked":true,
         "source":1,"label":"mine"}
    """.trimIndent()

    @Test
    fun shouldDecodeEveryFieldOfAMasternode() {
        val nodes = MasternodeCodec.decodeList("[$row]")
        assertEquals(1, nodes.size)
        val node = nodes[0]
        assertArrayEquals(ByteArray(32) { 0xaa.toByte() }, node.proTxHash)
        assertEquals(4294967295L, node.registrationHeight)
        assertTrue(node.isEvonode)
        assertEquals(3, node.status)
        assertNull(node.collateralTxid)
        assertArrayEquals(ByteArray(20) { 0xcc.toByte() }, node.ownerKeyHash)
        assertNull(node.votingKeyHash)
        assertEquals(443, node.platformHttpPort)
        assertEquals("1.2.3.4:9999", node.serviceAddress)
        assertArrayEquals(ByteArray(20) { 0x11 }, node.platformNodeId)
        assertTrue(node.platformInWallet)
        assertEquals(5L, node.platformKeyIndex)
        assertEquals(MasternodeSource.TRACKED, node.source)
        assertEquals("mine", node.label)
        assertEquals(node, MasternodeCodec.decodeList("[$row]")[0])
    }

    @Test
    fun shouldDecodeAnEmptyList() {
        assertTrue(MasternodeCodec.decodeList("[]").isEmpty())
    }

    @Test
    fun shouldReadAnUnknownSourceAsAWalletRecordAsSwiftDoes() {
        val node = MasternodeCodec.decodeList("[${row.replace("\"source\":1", "\"source\":7")}]")[0]
        assertEquals(MasternodeSource.WALLET, node.source)
    }

    @Test
    fun shouldDecodeTheWithdrawalKeysAndPreferTheTransferKey() {
        val both = MasternodeCodec.decodeWithdrawalKeys(
            """{"ownerKeyIndex":3,"transferKeyInWallet":true,"payoutAddress":"yPayout"}""",
        )
        assertEquals(3L, both.ownerKeyIndex)
        assertTrue(both.canWithdraw)
        assertTrue(both.canChooseDestination)
        assertEquals(MasternodeWithdrawalSigningKey.TRANSFER, both.preferredSigningKey)
        assertEquals("yPayout", both.payoutAddress)

        val ownerOnly = MasternodeCodec.decodeWithdrawalKeys(
            """{"ownerKeyIndex":0,"transferKeyInWallet":false,"payoutAddress":null}""",
        )
        assertTrue(ownerOnly.ownerKeyInWallet)
        assertFalse(ownerOnly.canChooseDestination)
        assertEquals(MasternodeWithdrawalSigningKey.OWNER, ownerOnly.preferredSigningKey)
        assertNull(ownerOnly.payoutAddress)

        val none = MasternodeCodec.decodeWithdrawalKeys(
            """{"ownerKeyIndex":null,"transferKeyInWallet":false,"payoutAddress":null}""",
        )
        assertFalse(none.canWithdraw)
        assertNull(none.preferredSigningKey)
    }

    @Test
    fun shouldDecodeWhatCanBeWithdrawn() {
        assertEquals(
            IdentityWithdrawalAmounts(minimum = 28_360_000L, maximum = 1_600_000_000L, feeReserve = 400_000_000L),
            IdentityWithdrawalAmounts.decode(
                """{"minimum":28360000,"maximum":1600000000,"feeReserve":400000000}""",
            ),
        )
        assertNull(
            IdentityWithdrawalAmounts.decode("""{"minimum":28360000,"maximum":null,"feeReserve":400000000}""").maximum,
        )
    }
}
