package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyMap
import java.math.BigInteger
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolder
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHoldersPage
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHolding
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareHoldingState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOfferState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOffersPage
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareOpenOffer
import org.dashfoundation.dashsdk.feeshares.ContractFeeSharePurchaseState
import org.dashfoundation.dashsdk.feeshares.ContractFeeShareTransferState
import org.dashfoundation.dashsdk.moderation.ClaimedContractFees
import org.dashfoundation.dashsdk.moderation.ContractFeePot
import org.dashfoundation.dashsdk.moderation.ContractFeePotState
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotClaim
import org.dashfoundation.dashsdk.moderation.ContractSharedOwnerPotPayout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test

/**
 * The fee share calls (protocol version 16): their arguments as the Kotlin SDK takes them, and
 * their results as the plain shapes of `src/NativeDashSdkContracts.ts`, the ones
 * `ios/DashSdkContractsMarshal.swift` writes. Credits and the two values 128 bits wide cross
 * as decimal strings; a number of shares as a JavaScript number.
 */
class ContractFeeSharesMarshalTest {

    private fun args(vararg keysAndValues: Any?) = ContractArgs(JavaOnlyMap.of(*keysAndValues), "args")

    private fun refusal(block: () -> Unit): String? = try {
        block()
        fail("expected a BridgeException")
        null
    } catch (e: BridgeException) {
        e.message
    }

    private val wide = BigInteger("18446744073709551616")
    private val holding = ContractFeeShareHolding(600_000u, wide, ULong.MAX_VALUE)
    private val holdingMap = mapOf(
        "shares" to 600_000.0,
        "settledIndex" to "18446744073709551616",
        "unclaimed" to "18446744073709551615",
    )
    private val offer = ContractFeeShareOffer(200_000u, ULong.MAX_VALUE)
    private val offerMap = mapOf("shares" to 200_000.0, "pricePerShare" to "18446744073709551615")

    /** The numbers a write takes are read as they are: the module refuses none the SDK could take. */
    @Test
    fun `should read shares and a price as the numbers given, zero included`() {
        assertEquals(0u, args("shares", 0.0).uint("shares"))
        assertEquals(UInt.MAX_VALUE, args("shares", 4294967295.0).uint("shares"))
        assertEquals(0uL, args("pricePerShare", "0").ulong("pricePerShare"))
        assertEquals(ULong.MAX_VALUE, args("totalAgreedPrice", "18446744073709551615").ulong("totalAgreedPrice"))
    }

    /** What the Kotlin types cannot hold is a bridge error naming the field, never a smaller number. */
    @Test
    fun `should refuse a number the Kotlin type cannot hold`() {
        assertEquals(
            "args.shares must be a whole number from 0 to 4294967295",
            refusal { args("shares", 4294967296.0).uint("shares") },
        )
        assertEquals(
            "args.shares must be a whole number from 0 to 4294967295",
            refusal { args("shares", 1.5).uint("shares") },
        )
        assertEquals(
            "args.pricePerShare does not fit in an unsigned 64-bit integer",
            refusal { args("pricePerShare", "18446744073709551616").ulong("pricePerShare") },
        )
        assertEquals(
            "args.totalAgreedPrice is not an unsigned decimal string",
            refusal { args("totalAgreedPrice", "1e3").ulong("totalAgreedPrice") },
        )
    }

    @Test
    fun `should write a holding state with its wide values as decimal strings`() {
        assertEquals(
            mapOf(
                "contractId" to "c",
                "holding" to holdingMap,
                "potCredits" to "18446744073709551615",
                "paidOut" to "340282366920938463463374607431768211455",
            ),
            ContractsResults.feeShareHoldingState(
                ContractFeeShareHoldingState(
                    "c", holding, ULong.MAX_VALUE, BigInteger("340282366920938463463374607431768211455"),
                ),
            ),
        )
        val bare = ContractsResults.feeShareHoldingState(ContractFeeShareHoldingState("c", null, 7u, null))
        assertEquals(mapOf("contractId" to "c", "holding" to null, "potCredits" to "7", "paidOut" to null), bare)
    }

    /** Pages keep the order they came in, and a page without a cursor writes `null` for it. */
    @Test
    fun `should write the pages in the order they came with the cursor as given`() {
        val holders = ContractsResults.feeShareHoldersPage(
            ContractFeeShareHoldersPage(
                listOf(
                    ContractFeeShareHolder("z", holding),
                    ContractFeeShareHolder("a", ContractFeeShareHolding(0u, BigInteger.ZERO, 5u)),
                ),
                nextStartAfter = "a",
            ),
        )
        assertEquals(
            mapOf(
                "holders" to listOf(
                    holdingMap + ("identityId" to "z"),
                    mapOf("shares" to 0.0, "settledIndex" to "0", "unclaimed" to "5", "identityId" to "a"),
                ),
                "nextStartAfter" to "a",
            ),
            holders,
        )
        val offers = ContractsResults.feeShareOffersPage(
            ContractFeeShareOffersPage(
                listOf(
                    ContractFeeShareOpenOffer("dear", 1u, ULong.MAX_VALUE),
                    ContractFeeShareOpenOffer("cheap", 2u, 1u),
                ),
                nextStartAfter = null,
            ),
        )
        assertEquals(
            mapOf(
                "offers" to listOf(
                    mapOf("sellerId" to "dear", "shares" to 1.0, "pricePerShare" to "18446744073709551615"),
                    mapOf("sellerId" to "cheap", "shares" to 2.0, "pricePerShare" to "1"),
                ),
                "nextStartAfter" to null,
            ),
            offers,
        )
    }

    @Test
    fun `should write the state each write returns with absent values as null`() {
        assertEquals(
            mapOf(
                "contractId" to "c",
                "senderId" to "s",
                "senderHolding" to holdingMap,
                "senderOffer" to offerMap,
                "recipientId" to "r",
                "recipientHolding" to null,
            ),
            ContractsResults.feeShareTransferState(ContractFeeShareTransferState("c", "s", holding, offer, "r", null)),
        )
        assertEquals(
            mapOf("contractId" to "c", "sellerId" to "s", "offer" to offerMap),
            ContractsResults.feeShareOfferState(ContractFeeShareOfferState("c", "s", offer)),
        )
        assertNull(ContractsResults.feeShareOfferState(ContractFeeShareOfferState("c", "s", null))["offer"])
        assertEquals(
            mapOf(
                "contractId" to "c",
                "buyerId" to "b",
                "buyerHolding" to holdingMap,
                "buyerBalance" to "18446744073709551615",
                "sellerId" to "s",
                "sellerHolding" to null,
                "sellerOffer" to null,
                "sellerBalance" to null,
            ),
            ContractsResults.feeSharePurchaseState(
                ContractFeeSharePurchaseState("c", "b", holding, ULong.MAX_VALUE, "s", null, null, null),
            ),
        )
        assertEquals(
            "50000000",
            ContractsResults.feeSharePurchaseState(
                ContractFeeSharePurchaseState("c", "b", null, 1u, "s", holding, offer, 50_000_000u),
            )["sellerBalance"],
        )
    }

    /** The claim of a shared owner pot carries the holding and the payout the SDK established, and no amount paid. */
    @Test
    fun `should write the shared owner pot of a claim`() {
        for (payout in ContractSharedOwnerPotPayout.entries) {
            val claimed = ContractsResults.claimedFees(
                ClaimedContractFees(
                    contractId = "c",
                    pot = ContractFeePot.OWNER,
                    potAfterClaim = ContractFeePotState(5u, null, null, null),
                    balances = emptyList(),
                    sharedOwnerPot = ContractSharedOwnerPotClaim("o", payout, holding, 0u, wide),
                ),
            )
            assertEquals(
                mapOf(
                    "claimantId" to "o",
                    "payout" to payout.jsonName,
                    "holding" to holdingMap,
                    "owed" to "0",
                    "paidOut" to "18446744073709551616",
                ),
                claimed["sharedOwnerPot"],
            )
        }
    }
}
