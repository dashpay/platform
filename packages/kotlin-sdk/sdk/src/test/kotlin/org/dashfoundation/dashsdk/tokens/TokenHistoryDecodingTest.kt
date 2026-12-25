package org.dashfoundation.dashsdk.tokens

import org.dashfoundation.dashsdk.persistence.base58Encode
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * [TokenHistoryPage.fromJson] against the page JSON
 * `rs-platform-wallet-ffi/src/tokens/history.rs` writes: every event type,
 * amounts as strings up to 2^64 - 1, ids as base58, and the refusals the
 * Swift decoder makes.
 */
class TokenHistoryDecodingTest {

    private val doc = ByteArray(32) { 1 }
    private val actor = ByteArray(32) { 2 }
    private val other = ByteArray(32) { 0 }.also { it[31] = 9 }
    private fun b58(bytes: ByteArray) = base58Encode(bytes)

    private fun page(type: String, event: String, next: String = "null") =
        """{"entries":[{"documentId":"${b58(doc)}","actorId":"${b58(actor)}","createdAtMs":1700000000000,""" +
            """"blockHeight":18446744073709551615,"type":"$type","event":$event}],"nextStartAfter":$next}"""

    private fun single(type: String, event: String): TokenHistoryEvent =
        TokenHistoryPage.fromJson(page(type, event)).entries.single().event

    @Test
    fun should_decode_the_entry_fields_and_the_next_page_cursor() {
        val parsed = TokenHistoryPage.fromJson(
            page("mint", """{"amount":"5","recipientId":"${b58(other)}","note":null}""", "\"${b58(other)}\""),
        )
        val entry = parsed.entries.single()
        assertArrayEquals(doc, entry.documentId)
        assertArrayEquals(actor, entry.actorId)
        assertEquals(1_700_000_000_000uL, entry.createdAtMs)
        assertEquals(ULong.MAX_VALUE, entry.blockHeight)
        assertArrayEquals(other, parsed.nextStartAfter)
        assertEquals(TokenHistoryEvent.Mint(5uL, other, null), entry.event)
    }

    @Test
    fun should_decode_an_empty_last_page() {
        val parsed = TokenHistoryPage.fromJson("""{"entries":[],"nextStartAfter":null}""")
        assertEquals(emptyList<TokenHistoryEntry>(), parsed.entries)
        assertNull(parsed.nextStartAfter)
    }

    @Test
    fun should_decode_every_event_type() {
        val id = b58(other)
        assertEquals(
            TokenHistoryEvent.Burn(18446744073709551615uL, other, "n"),
            single("burn", """{"amount":"18446744073709551615","burnFromId":"$id","note":"n"}"""),
        )
        assertEquals(
            TokenHistoryEvent.Transfer(
                7uL, other, "hi",
                TokenHistorySharedEncryptedNote(1, 2, byteArrayOf(0x0a, 0x0b)),
                TokenHistoryPersonalEncryptedNote(3, 4, byteArrayOf(0x01)),
            ),
            single(
                "transfer",
                """{"amount":"7","recipientId":"$id","publicNote":"hi",""" +
                    """"sharedEncryptedNote":{"senderKeyIndex":1,"recipientKeyIndex":2,"data":"0a0b"},""" +
                    """"personalEncryptedNote":{"rootEncryptionKeyIndex":3,"derivationEncryptionKeyIndex":4,"data":"01"}}""",
            ),
        )
        assertEquals(
            TokenHistoryEvent.Claim(
                9uL, other, TokenHistoryClaimDistribution.ONCE_PER_IDENTITY,
                TokenHistoryClaimRecipientKind.EVONODE, null,
            ),
            single(
                "claim",
                """{"amount":"9","recipientId":"$id","distribution":"oncePerIdentity","recipientKind":"evonode","note":null}""",
            ),
        )
        assertEquals(
            TokenHistoryEvent.DirectPricing(
                TokenHistoryPriceSchedule.SetPrices(listOf(TokenPriceTier(1uL, 10uL), TokenPriceTier(100uL, 8uL))),
                null,
            ),
            single(
                "directPricing",
                """{"priceSchedule":{"kind":"setPrices","tiers":[{"amount":"1","price":"10"},""" +
                    """{"amount":"100","price":"8"}]},"note":null}""",
            ),
        )
        assertEquals(
            TokenHistoryEvent.DirectPricing(TokenHistoryPriceSchedule.SinglePrice(3uL), "x"),
            single("directPricing", """{"priceSchedule":{"kind":"singlePrice","price":"3"},"note":"x"}"""),
        )
        assertEquals(
            TokenHistoryEvent.DirectPricing(null, null),
            single("directPricing", """{"priceSchedule":null,"note":null}"""),
        )
        assertEquals(
            TokenHistoryEvent.DirectPurchase(2uL, 30uL),
            single("directPurchase", """{"amount":"2","totalCost":"30"}"""),
        )
        assertEquals(TokenHistoryEvent.Freeze(other, null), single("freeze", """{"frozenIdentityId":"$id","note":null}"""))
        assertEquals(TokenHistoryEvent.Unfreeze(other, "u"), single("unfreeze", """{"frozenIdentityId":"$id","note":"u"}"""))
        assertEquals(
            TokenHistoryEvent.DestroyFrozenFunds(other, 4uL, null),
            single("destroyFrozenFunds", """{"frozenIdentityId":"$id","amount":"4","note":null}"""),
        )
        assertEquals(
            TokenHistoryEvent.EmergencyAction(TokenHistoryEmergencyAction.RESUME, null),
            single("emergencyAction", """{"action":"resume","note":null}"""),
        )
        assertEquals(
            TokenHistoryEvent.ConfigUpdate(4, "Max Supply: 5000", null),
            single("configUpdate", """{"changeItemType":4,"description":"Max Supply: 5000","note":null}"""),
        )
    }

    @Test
    fun should_name_each_event_by_its_kind() {
        assertEquals(TokenHistoryKind.MINT, TokenHistoryEvent.Mint(1uL, other, null).kind)
        assertEquals(TokenHistoryKind.CONFIG_UPDATE, TokenHistoryEvent.ConfigUpdate(1, "", null).kind)
        assertEquals((0..10).toList(), TokenHistoryKind.entries.map { it.value })
    }

    @Test
    fun should_refuse_an_unknown_event_type_or_a_malformed_value() {
        assertThrows(IllegalArgumentException::class.java) { single("shieldedMint", "{}") }
        assertThrows(IllegalArgumentException::class.java) {
            single("mint", """{"amount":"-1","recipientId":"${b58(other)}","note":null}""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            single("mint", """{"amount":"1","recipientId":"notbase58!","note":null}""")
        }
        assertThrows(IllegalArgumentException::class.java) {
            single("emergencyAction", """{"action":"halt","note":null}""")
        }
    }

    @Test
    fun should_read_base58_identifiers_of_exactly_32_bytes() {
        assertArrayEquals(ByteArray(32), base58Identifier(base58Encode(ByteArray(32))))
        assertArrayEquals(other, base58Identifier(base58Encode(other)))
        assertNull(base58Identifier(base58Encode(ByteArray(31) { 5 })))
        assertNull(base58Identifier("0OIl"))
    }
}
