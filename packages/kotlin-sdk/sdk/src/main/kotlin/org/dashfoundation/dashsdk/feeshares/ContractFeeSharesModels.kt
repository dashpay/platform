package org.dashfoundation.dashsdk.feeshares

import java.math.BigInteger
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.dashfoundation.dashsdk.errors.DashSdkError

// Contract fee shares (protocol version 16). A contract may divide its owner fee pot into
// shares held by identities. The types below are the shapes the fee share functions of
// `rs-sdk-ffi` (`dash_sdk_contract_get_fee_share_*`) and of `platform-wallet-ffi`
// (`platform_wallet_contract_fee_share_*`) write: identifiers as base58 strings, a number of
// shares and an amount of credits as JSON integers, and the two values 128 bits wide
// (`settledIndex`, `paidOut`) as decimal strings. Rust decides every value here; these types
// only carry them. Port of the Swift SDK's `ContractFeeShares/ContractFeeShares.swift`; the
// names follow the JavaScript SDK and, for the state a write returns, the Rust SDK.

/** What one identity holds of a contract's fee shares. */
data class ContractFeeShareHolding(
    /**
     * How many of the contract's shares the identity holds. A holding with no shares left
     * stays until its unclaimed credits are claimed.
     */
    val shares: UInt,
    /** The credits one share had earned when the holding was last settled. 128 bits wide. */
    val settledIndex: BigInteger,
    /**
     * The credits the holding had earned when it was last settled and has not claimed. It is
     * not what the holding is owed now: that also counts what its shares earned since.
     */
    val unclaimed: ULong,
)

/** A standing offer of fee shares for sale: how many, and the credits a buyer pays for one. */
data class ContractFeeShareOffer(
    /** How many of the seller's shares are for sale. */
    val shares: UInt,
    /** The credits a buyer pays for one share. */
    val pricePerShare: ULong,
)

/**
 * One identity's holding of a contract's fee shares, with the credits in the contract's owner
 * fee pot and what the holders were paid out of it ([ContractFeeShares.holding]).
 *
 * It does not say what the holding is owed: that also needs the contract's number of shares,
 * and Rust computes it. For the identities of a wallet,
 * `ManagedPlatformWallet.contractFeeClaimEligibility` gives it (`feeShareOwed`).
 */
data class ContractFeeShareHoldingState(
    /** The contract the holding was read for, base58. */
    val contractId: String,
    /** The holding; null when the identity holds no fee shares of the contract. */
    val holding: ContractFeeShareHolding?,
    /** The credits in the contract's owner fee pot, on a contract without fee shares too. */
    val potCredits: ULong,
    /**
     * The credits the holders were ever paid out of the pot, 128 bits wide; null when the
     * contract declares no fee shares.
     */
    val paidOut: BigInteger?,
)

/** One holder of a contract's fee shares: the identity and what it holds. */
data class ContractFeeShareHolder(
    /** The identity that holds the shares, base58. */
    val identityId: String,
    /** What it holds. */
    val holding: ContractFeeShareHolding,
)

/** One page of the holders of a contract's fee shares, in identity id order. */
data class ContractFeeShareHoldersPage(
    /**
     * The holders, in the order the node returned them. A holding with no shares left and
     * credits still to claim is listed too.
     */
    val holders: List<ContractFeeShareHolder>,
    /**
     * The cursor of the next page, as Rust gave it; null when this page holds fewer holders
     * than the limit, which makes it the last. A full final page carries one, and the page
     * after it is empty.
     */
    val nextStartAfter: String?,
)

/** One identity's open offer of fee shares for sale. A seller has at most one for a contract. */
data class ContractFeeShareOpenOffer(
    /** The identity that offers the shares, base58. */
    val sellerId: String,
    /** How many of its shares it offers. */
    val shares: UInt,
    /** The credits a buyer pays for one share. */
    val pricePerShare: ULong,
)

/**
 * One page of the open offers of a contract's fee shares, in seller id order.
 *
 * Seller id order is the only order the offers are stored in. No page is sorted by price, on
 * the node, in Rust or here: the cheapest offer of a contract is found by reading every page.
 */
data class ContractFeeShareOffersPage(
    /** The offers, in the order the node returned them. */
    val offers: List<ContractFeeShareOpenOffer>,
    /** The cursor of the next page, as Rust gave it; null when this page is the last. */
    val nextStartAfter: String?,
)

/**
 * The state the proof of a transfer of fee shares shows: the holdings of both identities and
 * the sender's offer. It is the affected state at the proof's block, not evidence that the
 * transfer executed: a later transition changes the same keys again.
 */
data class ContractFeeShareTransferState(
    val contractId: String,
    /** The identity that sent the shares, base58. */
    val senderId: String,
    /** The sender's holding; null when the proof shows none. */
    val senderHolding: ContractFeeShareHolding?,
    /**
     * The sender's offer, which a transfer lowers when it leaves the sender with fewer free
     * shares than it offers; null when it has none.
     */
    val senderOffer: ContractFeeShareOffer?,
    /** The identity that received the shares, base58. */
    val recipientId: String,
    /** The recipient's holding; null when the proof shows none. */
    val recipientHolding: ContractFeeShareHolding?,
)

/**
 * The state the proof of the setting of an offer, or of its withdrawal, shows: the seller's
 * offer. It is the affected state at the proof's block, not evidence that the transition
 * executed.
 */
data class ContractFeeShareOfferState(
    val contractId: String,
    /** The identity whose offer it is, base58. */
    val sellerId: String,
    /** The seller's offer; null when it has none, as after a withdrawal that executed. */
    val offer: ContractFeeShareOffer?,
)

/**
 * The state the proof of a purchase of fee shares shows: the holdings and the credit balances
 * of the buyer and of the seller, and the seller's offer. It is the affected state at the
 * proof's block, not evidence that the purchase executed, and it does not say what was
 * charged: the buyer pays the seller's price, which may be less than the total it agreed to.
 */
data class ContractFeeSharePurchaseState(
    val contractId: String,
    /** The identity that bought, base58. */
    val buyerId: String,
    /** The buyer's holding; null when the proof shows none. */
    val buyerHolding: ContractFeeShareHolding?,
    /** The buyer's credit balance. */
    val buyerBalance: ULong,
    /** The identity whose offer was bought from, base58. */
    val sellerId: String,
    /** The seller's holding; null when the proof shows none. */
    val sellerHolding: ContractFeeShareHolding?,
    /** The seller's offer, lowered by what was bought; null when nothing of it is left. */
    val sellerOffer: ContractFeeShareOffer?,
    /** The seller's credit balance; null when the proof shows none. */
    val sellerBalance: ULong?,
)

/**
 * Decodes the JSON the fee share FFI functions return. Shared by the wrappers and the JVM
 * decoder tests, so both read the same way. A malformed value throws
 * [DashSdkError.SerializationError].
 */
internal object ContractFeeSharesJson {

    fun holdingState(json: String): ContractFeeShareHoldingState = parseObject(json).let { o ->
        ContractFeeShareHoldingState(
            contractId = o.string("contractId"),
            holding = o.optionalObj("holding")?.let(::holding),
            potCredits = o.credits("potCredits"),
            paidOut = o.optionalWide("paidOut"),
        )
    }

    fun holdersPage(json: String): ContractFeeShareHoldersPage = parseObject(json).let { o ->
        ContractFeeShareHoldersPage(
            holders = o.array("holders").map { element ->
                val holder = element as? JsonObject ?: throw malformed("holders")
                ContractFeeShareHolder(identityId = holder.string("identityId"), holding = holding(holder))
            },
            nextStartAfter = o.optionalString("nextStartAfter"),
        )
    }

    fun offersPage(json: String): ContractFeeShareOffersPage = parseObject(json).let { o ->
        ContractFeeShareOffersPage(
            offers = o.array("offers").map { openOffer(it as? JsonObject ?: throw malformed("offers")) },
            nextStartAfter = o.optionalString("nextStartAfter"),
        )
    }

    fun openOffer(json: String): ContractFeeShareOpenOffer = openOffer(parseObject(json))

    fun transferState(json: String): ContractFeeShareTransferState = parseObject(json).let { o ->
        ContractFeeShareTransferState(
            contractId = o.string("contractId"),
            senderId = o.string("senderId"),
            senderHolding = o.optionalObj("senderHolding")?.let(::holding),
            senderOffer = o.optionalObj("senderOffer")?.let(::offer),
            recipientId = o.string("recipientId"),
            recipientHolding = o.optionalObj("recipientHolding")?.let(::holding),
        )
    }

    fun offerState(json: String): ContractFeeShareOfferState = parseObject(json).let { o ->
        ContractFeeShareOfferState(
            contractId = o.string("contractId"),
            sellerId = o.string("sellerId"),
            offer = o.optionalObj("offer")?.let(::offer),
        )
    }

    fun purchaseState(json: String): ContractFeeSharePurchaseState = parseObject(json).let { o ->
        ContractFeeSharePurchaseState(
            contractId = o.string("contractId"),
            buyerId = o.string("buyerId"),
            buyerHolding = o.optionalObj("buyerHolding")?.let(::holding),
            buyerBalance = o.credits("buyerBalance"),
            sellerId = o.string("sellerId"),
            sellerHolding = o.optionalObj("sellerHolding")?.let(::holding),
            sellerOffer = o.optionalObj("sellerOffer")?.let(::offer),
            sellerBalance = o.optionalCredits("sellerBalance"),
        )
    }

    /** A holding's three values, read from [o]: an object of its own, or a holder's row. */
    internal fun holding(o: JsonObject) = ContractFeeShareHolding(
        shares = o.shares("shares"),
        settledIndex = o.wide("settledIndex"),
        unclaimed = o.credits("unclaimed"),
    )

    private fun offer(o: JsonObject) =
        ContractFeeShareOffer(shares = o.shares("shares"), pricePerShare = o.credits("pricePerShare"))

    private fun openOffer(o: JsonObject) = ContractFeeShareOpenOffer(
        sellerId = o.string("sellerId"),
        shares = o.shares("shares"),
        pricePerShare = o.credits("pricePerShare"),
    )

    // ── JSON access ────────────────────────────────────────────────────

    private fun parseObject(json: String): JsonObject {
        val element = try {
            Json.parseToJsonElement(json)
        } catch (e: SerializationException) {
            throw DashSdkError.SerializationError("Malformed contract fee shares JSON: ${excerpt(json)}", e)
        }
        return element as? JsonObject
            ?: throw DashSdkError.SerializationError("Malformed contract fee shares JSON: ${excerpt(json)}")
    }

    private fun excerpt(json: String): String =
        if (json.length <= EXCERPT_CHARS) json else "${json.take(EXCERPT_CHARS)}... (${json.length} chars)"

    private const val EXCERPT_CHARS = 200

    /** The literal of a JSON number, as written: never rounded through a Double. */
    private fun numberContent(element: JsonElement?, name: String): String =
        (element as? JsonPrimitive)?.takeUnless { it.isString || it is JsonNull }?.content
            ?: throw malformed(name)

    private fun JsonObject.string(name: String): String =
        (this[name] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: throw malformed(name)

    private fun JsonObject.optionalString(name: String): String? = when (this[name]) {
        null, JsonNull -> null
        else -> string(name)
    }

    private fun JsonObject.array(name: String): JsonArray = this[name] as? JsonArray ?: throw malformed(name)

    private fun JsonObject.optionalObj(name: String): JsonObject? = when (val value = this[name]) {
        null, JsonNull -> null
        is JsonObject -> value
        else -> throw malformed(name)
    }

    /** A number of shares: the whole `u32` range, as Rust writes it. */
    private fun JsonObject.shares(name: String): UInt =
        numberContent(this[name], name).toUIntOrNull() ?: throw malformed(name)

    /** An amount of credits: the whole `u64` range, as Rust writes it. */
    internal fun JsonObject.credits(name: String): ULong =
        numberContent(this[name], name).toULongOrNull() ?: throw malformed(name)

    private fun JsonObject.optionalCredits(name: String): ULong? = when (this[name]) {
        null, JsonNull -> null
        else -> credits(name)
    }

    /** A value 128 bits wide, which Rust writes as a decimal string. */
    internal fun JsonObject.wide(name: String): BigInteger {
        val text = string(name)
        if (text.isEmpty() || !text.all { it in '0'..'9' }) throw malformed(name)
        return BigInteger(text).takeIf { it.bitLength() <= 128 } ?: throw malformed(name)
    }

    private fun JsonObject.optionalWide(name: String): BigInteger? = when (this[name]) {
        null, JsonNull -> null
        else -> wide(name)
    }

    private fun malformed(name: String) =
        DashSdkError.SerializationError("Contract fee shares JSON has no valid \"$name\"")
}
