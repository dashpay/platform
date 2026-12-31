package org.dashfoundation.dashsdk.feeshares

import java.math.BigInteger
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.moderation.ContractFeeClaimBalance
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeeShareOwed
import org.dashfoundation.dashsdk.moderation.ContractModerationJson
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotClaim
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotPayout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decoding of what the fee share natives return. Kotlin counterpart of the Swift SDK's
 * `ContractFeeSharesDecodingTests`: the payloads follow the ones the FFI crates' own tests pin
 * (`rs-sdk-ffi/src/contract_fee_shares.rs`, `rs-platform-wallet-ffi/src/contract_fee_shares.rs`
 * and `contract_fee_claim.rs`). Pure JVM: no native library is loaded.
 */
class ContractFeeSharesModelsTest {

    private val id1 = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
    private val id2 = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"
    private val id3 = "CktRuQ2mttgRGkXJtyksdKHjUdc2C4TgDzyB98oEzy8"

    /** 2^64, the first value 64 bits do not hold. */
    private val wideIndexText = "18446744073709551616"
    private val wideIndex = BigInteger(wideIndexText)
    private val maxText = "340282366920938463463374607431768211455"

    @Test
    fun shouldDecodeAHoldingStateWithItsWideValuesExactly() {
        val state = ContractFeeSharesJson.holdingState(
            """{"contractId":"$id1","holding":{"shares":4294967295,"settledIndex":"$wideIndexText",""" +
                """"unclaimed":18446744073709551615},"potCredits":18446744073709551615,"paidOut":"$maxText"}""",
        )
        assertEquals(id1, state.contractId)
        assertEquals(ContractFeeShareHolding(UInt.MAX_VALUE, wideIndex, ULong.MAX_VALUE), state.holding)
        assertEquals(ULong.MAX_VALUE, state.potCredits)
        assertEquals(BigInteger(maxText), state.paidOut)
    }

    /** An identity without a holding on a contract without fee shares: Rust writes neither key. */
    @Test
    fun shouldDecodeAStateWithoutAHoldingAndWithoutFeeShares() {
        val state = ContractFeeSharesJson.holdingState("""{"contractId":"$id1","potCredits":7}""")
        assertNull(state.holding)
        assertNull(state.paidOut)
        assertEquals(7uL, state.potCredits)
    }

    @Test
    fun shouldDecodeAHoldersPageInTheOrderItCameWithItsCursor() {
        val page = ContractFeeSharesJson.holdersPage(
            """{"holders":[{"identityId":"$id3","shares":5,"settledIndex":"12","unclaimed":0},""" +
                """{"identityId":"$id2","shares":0,"settledIndex":"$wideIndexText","unclaimed":7200000}],""" +
                """"nextStartAfter":"$id2"}""",
        )
        assertEquals(
            listOf(
                ContractFeeShareHolder(id3, ContractFeeShareHolding(5u, BigInteger.valueOf(12), 0u)),
                ContractFeeShareHolder(id2, ContractFeeShareHolding(0u, wideIndex, 7_200_000u)),
            ),
            page.holders,
        )
        assertEquals(id2, page.nextStartAfter)

        val last = ContractFeeSharesJson.holdersPage("""{"holders":[]}""")
        assertTrue(last.holders.isEmpty())
        assertNull("a page without a cursor is the last", last.nextStartAfter)
    }

    /** Offers come in seller id order whatever their prices are: the dearest stays first. */
    @Test
    fun shouldDecodeAnOffersPageWithoutSortingItByPrice() {
        val page = ContractFeeSharesJson.offersPage(
            """{"offers":[{"sellerId":"$id1","shares":200000,"pricePerShare":18446744073709551615},""" +
                """{"sellerId":"$id2","shares":1,"pricePerShare":1}]}""",
        )
        assertEquals(
            listOf(
                ContractFeeShareOpenOffer(id1, 200_000u, ULong.MAX_VALUE),
                ContractFeeShareOpenOffer(id2, 1u, 1u),
            ),
            page.offers,
        )
        assertNull(page.nextStartAfter)
        assertEquals(
            ContractFeeShareOpenOffer(id3, 200_000u, 1_000u),
            ContractFeeSharesJson.openOffer("""{"sellerId":"$id3","shares":200000,"pricePerShare":1000}"""),
        )
    }

    @Test
    fun shouldRefuseAWideValueThatIsNotADecimalNumberOf128Bits() {
        for (bad in listOf("\"0x10\"", "\"-1\"", "\"\"", "\"340282366920938463463374607431768211456\"", "12")) {
            assertThrows(bad, DashSdkError.SerializationError::class.java) {
                ContractFeeSharesJson.holdersPage(
                    """{"holders":[{"identityId":"$id3","shares":1,"settledIndex":$bad,"unclaimed":0}]}""",
                )
            }
        }
        // A number of shares above 32 bits, and credits above 64, are not read as smaller ones.
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractFeeSharesJson.openOffer("""{"sellerId":"$id3","shares":4294967296,"pricePerShare":1}""")
        }
        assertThrows(DashSdkError.SerializationError::class.java) {
            ContractFeeSharesJson.openOffer("""{"sellerId":"$id3","shares":1,"pricePerShare":18446744073709551616}""")
        }
    }

    @Test
    fun shouldDecodeTheStateATransferAffects() {
        val state = ContractFeeSharesJson.transferState(
            """{"contractId":"$id1","senderId":"$id2",""" +
                """"senderHolding":{"shares":500000,"settledIndex":"$wideIndexText","unclaimed":7200000},""" +
                """"senderOffer":{"shares":100000,"pricePerShare":18446744073709551615},""" +
                """"recipientId":"$id3","recipientHolding":null}""",
        )
        assertEquals(
            ContractFeeShareTransferState(
                contractId = id1,
                senderId = id2,
                senderHolding = ContractFeeShareHolding(500_000u, wideIndex, 7_200_000u),
                senderOffer = ContractFeeShareOffer(100_000u, ULong.MAX_VALUE),
                recipientId = id3,
                recipientHolding = null,
            ),
            state,
        )
    }

    @Test
    fun shouldDecodeAnOfferAndNoOfferOnceItIsWithdrawn() {
        val offered = ContractFeeSharesJson.offerState(
            """{"contractId":"$id1","sellerId":"$id2","offer":{"shares":200000,"pricePerShare":1000}}""",
        )
        assertEquals(ContractFeeShareOfferState(id1, id2, ContractFeeShareOffer(200_000u, 1_000u)), offered)
        val withdrawn = ContractFeeSharesJson.offerState("""{"contractId":"$id1","sellerId":"$id2","offer":null}""")
        assertNull(withdrawn.offer)
    }

    @Test
    fun shouldDecodeTheStateAPurchaseAffects() {
        val state = ContractFeeSharesJson.purchaseState(
            """{"contractId":"$id1","buyerId":"$id2",""" +
                """"buyerHolding":{"shares":50000,"settledIndex":"12","unclaimed":0},""" +
                """"buyerBalance":18446744073709551615,"sellerId":"$id3",""" +
                """"sellerHolding":{"shares":550000,"settledIndex":"12","unclaimed":7200000},""" +
                """"sellerOffer":{"shares":150000,"pricePerShare":1000},"sellerBalance":50000000}""",
        )
        assertEquals(ULong.MAX_VALUE, state.buyerBalance)
        assertEquals(50_000u, state.buyerHolding?.shares)
        assertEquals(7_200_000uL, state.sellerHolding?.unclaimed)
        assertEquals(ContractFeeShareOffer(150_000u, 1_000u), state.sellerOffer)
        assertEquals(50_000_000uL, state.sellerBalance)

        val bare = ContractFeeSharesJson.purchaseState(
            """{"contractId":"$id1","buyerId":"$id2","buyerHolding":null,"buyerBalance":1,""" +
                """"sellerId":"$id3","sellerHolding":null,"sellerOffer":null,"sellerBalance":null}""",
        )
        assertNull(bare.buyerHolding)
        assertNull(bare.sellerHolding)
        assertNull(bare.sellerOffer)
        assertNull(bare.sellerBalance)
    }

    @Test
    fun shouldRefuseAWriteOutputOfAnotherShape() {
        for (decode in listOf<(String) -> Any>(
            ContractFeeSharesJson::transferState,
            ContractFeeSharesJson::offerState,
            ContractFeeSharesJson::purchaseState,
        )) {
            assertThrows(DashSdkError.SerializationError::class.java) { decode("[]") }
            assertThrows(DashSdkError.SerializationError::class.java) { decode("""{"contractId":1}""") }
        }
    }

    /**
     * The claim of a shared owner pot has the four keys of a whole pot's claim and
     * `sharedOwnerPot` beside them. It names no amount paid.
     */
    @Test
    fun shouldDecodeTheClaimOfASharedOwnerPot() {
        val claimed = ContractModerationJson.claimedFees(
            """{"contractId":"$id1","pot":"owner","potAfterClaim":{"credits":5145000},""" +
                """"balances":[{"identityId":"$id3","balance":9000000}],""" +
                """"sharedOwnerPot":{"claimantId":"$id3","payout":"holding",""" +
                """"holding":{"shares":600000,"settledIndex":"$wideIndexText","unclaimed":0},""" +
                """"owed":0,"paidOut":"$maxText"}}""",
        )
        assertEquals(ContractFeePot.OWNER, claimed.pot)
        assertNull("the pot was never paid out whole", claimed.potAfterClaim.lastClaimEpoch)
        assertEquals(listOf(ContractFeeClaimBalance(id3, 9_000_000u)), claimed.balances)
        assertEquals(
            ContractSharedOwnerPotClaim(
                claimantId = id3,
                payout = ContractSharedOwnerPotPayout.HOLDING,
                holding = ContractFeeShareHolding(600_000u, wideIndex, 0u),
                owed = 0u,
                paidOut = BigInteger(maxText),
            ),
            claimed.sharedOwnerPot,
        )
    }

    @Test
    fun shouldDecodeEveryPayoutRustNamesAndRefuseAnyOther() {
        fun claim(payout: String) = ContractModerationJson.claimedFees(
            """{"contractId":"$id1","pot":"owner","potAfterClaim":{"credits":0},"balances":[],""" +
                """"sharedOwnerPot":{"claimantId":"$id3","payout":"$payout","holding":null,"owed":7,"paidOut":"0"}}""",
        )
        for (payout in ContractSharedOwnerPotPayout.entries) {
            val shared = claim(payout.jsonName).sharedOwnerPot
            assertEquals(payout, shared?.payout)
            assertNull(shared?.holding)
            assertEquals(7uL, shared?.owed)
        }
        assertEquals(
            listOf("holding", "wholePotOrHolding", "notEstablished"),
            ContractSharedOwnerPotPayout.entries.map { it.jsonName },
        )
        assertThrows(DashSdkError.SerializationError::class.java) { claim("refunded") }
    }

    /** A pot paid out whole has no `sharedOwnerPot`, and none is made up. */
    @Test
    fun shouldLeaveSharedOwnerPotNullForAPotPaidOutWhole() {
        val claimed = ContractModerationJson.claimedFees(
            """{"contractId":"$id1","pot":"owner","potAfterClaim":{"credits":2,"lastClaimEpoch":12,""" +
                """"lastClaimTimeMs":1700000000000,"lastClaimantId":"$id3"},"balances":[]}""",
        )
        assertNull(claimed.sharedOwnerPot)
    }

    @Test
    fun shouldDecodeWhatEachOwnerPotClaimantIsOwed() {
        val eligibility = ContractModerationJson.feeClaimEligibility(
            """{"contractId":"$id1","ownerPotClaimants":["$id2"],""" +
                """"feeShareOwed":[{"identityId":"$id2","owed":18446744073709551615}],""" +
                """"moderatorsPotClaimants":[],"moderatorsPotTeam":"noModeration"}""",
        )
        assertEquals(listOf(ContractFeeShareOwed(id2, ULong.MAX_VALUE)), eligibility.feeShareOwed)
        assertEquals(listOf(id2), eligibility.claimants(ContractFeePot.OWNER))
    }
}
