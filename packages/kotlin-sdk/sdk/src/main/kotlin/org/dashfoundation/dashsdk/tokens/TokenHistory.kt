package org.dashfoundation.dashsdk.tokens

import java.math.BigInteger
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.TokenHistoryNative
import org.dashfoundation.dashsdk.wallet.op

// A token's event history, read through `rs-platform-wallet-ffi`'s
// `tokens/history.rs`. Port of
// `packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/Tokens/TokenHistory.swift`.
// The reads, their order (newest first), which (kind, role) pairs exist and
// the protocol version they need are the Rust wallet's; this file sends the
// arguments and decodes the page as received.

/**
 * A kind of token event the token history contract records. [value] is the
 * kind's position in the Rust wallet's `TokenHistoryKind::ALL`, which the FFI
 * reads. Swift `TokenHistoryKind`.
 */
enum class TokenHistoryKind(val value: Int) {
    MINT(0),
    BURN(1),
    TRANSFER(2),
    CLAIM(3),

    /** A change of the token's direct purchase price. */
    DIRECT_PRICING(4),
    DIRECT_PURCHASE(5),
    FREEZE(6),
    UNFREEZE(7),
    DESTROY_FROZEN_FUNDS(8),

    /** A pause or a resumption of the token. */
    EMERGENCY_ACTION(9),

    /** A change of one item of the token's configuration. */
    CONFIG_UPDATE(10),
    ;

    /**
     * Whether [Tokens.history] by date reads this kind: the Rust wallet's
     * answer (`platform_wallet_token_history_kind_is_indexed_by_date`), not
     * a table kept here.
     */
    fun isIndexedByDate(): Boolean = mapNativeErrors { TokenHistoryNative.kindIsIndexedByDate(value) }

    /**
     * Whether [Tokens.history] by an identity in [role] reads this kind: the
     * Rust wallet's answer, not a table kept here.
     */
    fun isIndexedByIdentity(role: TokenHistoryRole): Boolean =
        mapNativeErrors { TokenHistoryNative.kindIsIndexedByIdentity(value, role.value) }
}

/** What an identity is to the events a history read by identity returns. Swift `TokenHistoryRole`. */
enum class TokenHistoryRole(val value: Int) {
    /** The identity whose state transition caused the event. */
    ACTOR(0),

    /**
     * The identity the event names: the recipient of a mint, a transfer or a
     * claim, the identity tokens were burned from, the identity frozen,
     * unfrozen or whose frozen funds were destroyed.
     */
    SUBJECT(1),
}

/** A pause or a resumption of a token; [value] is the number a history document holds. */
enum class TokenHistoryEmergencyAction(val value: Int) {
    PAUSE(0),
    RESUME(1),
}

/** One page of a token's history, newest first. Swift `TokenHistoryPage`. */
class TokenHistoryPage(
    val entries: List<TokenHistoryEntry>,
    /** The `startAfter` of the next page (a 32-byte document id); `null` when this was the last one. */
    val nextStartAfter: ByteArray?,
) {
    override fun equals(other: Any?): Boolean =
        other is TokenHistoryPage && entries == other.entries && bytesEqual(nextStartAfter, other.nextStartAfter)

    override fun hashCode(): Int = 31 * entries.hashCode() + (nextStartAfter?.contentHashCode() ?: 0)

    override fun toString(): String = "TokenHistoryPage(entries=$entries, nextStartAfter=${nextStartAfter?.toHex()})"

    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        /**
         * Decode the page JSON `rs-platform-wallet-ffi/src/tokens/history.rs`
         * writes. Throws [IllegalArgumentException] for a document that is
         * not one, or an event type this SDK does not know.
         */
        fun fromJson(text: String): TokenHistoryPage {
            val root = json.parseToJsonElement(text).jsonObject
            val entries = (root["entries"] as? JsonArray ?: fail("entries is not an array"))
                .map { TokenHistoryEntry.fromJson(it as? JsonObject ?: fail("an entry is not an object")) }
            return TokenHistoryPage(entries, root.optionalIdentifier("nextStartAfter"))
        }
    }
}

/** One recorded token event. Swift `TokenHistoryEntry`. */
class TokenHistoryEntry(
    /** The history document's id. */
    val documentId: ByteArray,
    /**
     * The identity whose state transition caused the event: the minter, the
     * sender of a transfer, the claimant, the purchaser, the identity that
     * froze another or changed the configuration.
     */
    val actorId: ByteArray,
    /** The time of the block that recorded the event, in milliseconds since the Unix epoch. */
    val createdAtMs: ULong,
    /** The height of the block that recorded the event. */
    val blockHeight: ULong,
    val event: TokenHistoryEvent,
) {
    override fun equals(other: Any?): Boolean =
        other is TokenHistoryEntry && documentId.contentEquals(other.documentId) &&
            actorId.contentEquals(other.actorId) && createdAtMs == other.createdAtMs &&
            blockHeight == other.blockHeight && event == other.event

    override fun hashCode(): Int {
        var result = documentId.contentHashCode()
        result = 31 * result + actorId.contentHashCode()
        result = 31 * result + createdAtMs.hashCode()
        result = 31 * result + blockHeight.hashCode()
        return 31 * result + event.hashCode()
    }

    override fun toString(): String =
        "TokenHistoryEntry(documentId=${documentId.toHex()}, actorId=${actorId.toHex()}, " +
            "createdAtMs=$createdAtMs, blockHeight=$blockHeight, event=$event)"

    internal companion object {
        fun fromJson(entry: JsonObject): TokenHistoryEntry {
            val type = entry.string("type") ?: fail("an entry has no type")
            val event = entry["event"] as? JsonObject ?: fail("the $type entry has no event object")
            return TokenHistoryEntry(
                documentId = entry.identifier("documentId"),
                actorId = entry.identifier("actorId"),
                createdAtMs = entry.unsignedNumber("createdAtMs"),
                blockHeight = entry.unsignedNumber("blockHeight"),
                event = TokenHistoryEvent.fromJson(type, event),
            )
        }
    }
}

/** The encrypted note of a transfer both parties can read, as stored: nothing here decrypts it. */
class TokenHistorySharedEncryptedNote(
    val senderKeyIndex: Long,
    val recipientKeyIndex: Long,
    val data: ByteArray,
) {
    override fun equals(other: Any?): Boolean =
        other is TokenHistorySharedEncryptedNote && senderKeyIndex == other.senderKeyIndex &&
            recipientKeyIndex == other.recipientKeyIndex && data.contentEquals(other.data)

    override fun hashCode(): Int =
        31 * (31 * senderKeyIndex.hashCode() + recipientKeyIndex.hashCode()) + data.contentHashCode()
}

/** The encrypted note of a transfer only its sender can read, as stored: nothing here decrypts it. */
class TokenHistoryPersonalEncryptedNote(
    val rootEncryptionKeyIndex: Long,
    val derivationEncryptionKeyIndex: Long,
    val data: ByteArray,
) {
    override fun equals(other: Any?): Boolean =
        other is TokenHistoryPersonalEncryptedNote && rootEncryptionKeyIndex == other.rootEncryptionKeyIndex &&
            derivationEncryptionKeyIndex == other.derivationEncryptionKeyIndex && data.contentEquals(other.data)

    override fun hashCode(): Int =
        31 * (31 * rootEncryptionKeyIndex.hashCode() + derivationEncryptionKeyIndex.hashCode()) +
            data.contentHashCode()
}

/** The distribution a claim was paid from; [wireName] is the name the FFI writes. */
enum class TokenHistoryClaimDistribution(val wireName: String) {
    PRE_PROGRAMMED("preProgrammed"),
    PERPETUAL("perpetual"),
    ONCE_PER_IDENTITY("oncePerIdentity"),
}

/** What the recipient of a claim is to the distribution; [wireName] is the name the FFI writes. */
enum class TokenHistoryClaimRecipientKind(val wireName: String) {
    IDENTITY("identity"),
    CONTRACT_OWNER("contractOwner"),
    EVONODE("evonode"),
}

/** A direct purchase price a token was given (`TokenPricingSchedule` in rs-dpp). */
sealed interface TokenHistoryPriceSchedule {
    /** One price in credits per token, whatever the amount. */
    data class SinglePrice(val price: ULong) : TokenHistoryPriceSchedule

    /** Tiers in the order received (ascending minimum amount). */
    data class SetPrices(val tiers: List<TokenPriceTier>) : TokenHistoryPriceSchedule
}

/**
 * What happened, per kind of event. Amounts are raw token units, costs and
 * prices are credits. Swift `TokenHistoryEvent`.
 */
sealed interface TokenHistoryEvent {
    /** The kind of event this is. */
    val kind: TokenHistoryKind

    class Mint(val amount: ULong, val recipientId: ByteArray, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.MINT
        override fun equals(other: Any?) = other is Mint && amount == other.amount &&
            recipientId.contentEquals(other.recipientId) && note == other.note
        override fun hashCode() = listOf(amount, recipientId.contentHashCode(), note).hashCode()
    }

    class Burn(val amount: ULong, val burnFromId: ByteArray, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.BURN
        override fun equals(other: Any?) = other is Burn && amount == other.amount &&
            burnFromId.contentEquals(other.burnFromId) && note == other.note
        override fun hashCode() = listOf(amount, burnFromId.contentHashCode(), note).hashCode()
    }

    class Transfer(
        val amount: ULong,
        val recipientId: ByteArray,
        val publicNote: String?,
        val sharedEncryptedNote: TokenHistorySharedEncryptedNote?,
        val personalEncryptedNote: TokenHistoryPersonalEncryptedNote?,
    ) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.TRANSFER
        override fun equals(other: Any?) = other is Transfer && amount == other.amount &&
            recipientId.contentEquals(other.recipientId) && publicNote == other.publicNote &&
            sharedEncryptedNote == other.sharedEncryptedNote && personalEncryptedNote == other.personalEncryptedNote
        override fun hashCode() = listOf(
            amount, recipientId.contentHashCode(), publicNote, sharedEncryptedNote, personalEncryptedNote,
        ).hashCode()
    }

    class Claim(
        val amount: ULong,
        val recipientId: ByteArray,
        val distribution: TokenHistoryClaimDistribution,
        val recipientKind: TokenHistoryClaimRecipientKind,
        val note: String?,
    ) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.CLAIM
        override fun equals(other: Any?) = other is Claim && amount == other.amount &&
            recipientId.contentEquals(other.recipientId) && distribution == other.distribution &&
            recipientKind == other.recipientKind && note == other.note
        override fun hashCode() =
            listOf(amount, recipientId.contentHashCode(), distribution, recipientKind, note).hashCode()
    }

    /** [priceSchedule] is `null` when direct purchase was switched off. */
    data class DirectPricing(val priceSchedule: TokenHistoryPriceSchedule?, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.DIRECT_PRICING
    }

    data class DirectPurchase(val amount: ULong, val totalCost: ULong) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.DIRECT_PURCHASE
    }

    class Freeze(val frozenIdentityId: ByteArray, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.FREEZE
        override fun equals(other: Any?) = other is Freeze &&
            frozenIdentityId.contentEquals(other.frozenIdentityId) && note == other.note
        override fun hashCode() = listOf(frozenIdentityId.contentHashCode(), note).hashCode()
    }

    class Unfreeze(val frozenIdentityId: ByteArray, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.UNFREEZE
        override fun equals(other: Any?) = other is Unfreeze &&
            frozenIdentityId.contentEquals(other.frozenIdentityId) && note == other.note
        override fun hashCode() = listOf(frozenIdentityId.contentHashCode(), note).hashCode()
    }

    class DestroyFrozenFunds(val frozenIdentityId: ByteArray, val amount: ULong, val note: String?) :
        TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.DESTROY_FROZEN_FUNDS
        override fun equals(other: Any?) = other is DestroyFrozenFunds &&
            frozenIdentityId.contentEquals(other.frozenIdentityId) && amount == other.amount && note == other.note
        override fun hashCode() = listOf(frozenIdentityId.contentHashCode(), amount, note).hashCode()
    }

    data class EmergencyAction(val action: TokenHistoryEmergencyAction, val note: String?) : TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.EMERGENCY_ACTION
    }

    /**
     * [changeItemType] is the item's number in rs-dpp
     * (`TokenConfigurationChangeItem::u8_item_index`), [description] is
     * rs-dpp's text for the change.
     */
    data class ConfigUpdate(val changeItemType: Int, val description: String, val note: String?) :
        TokenHistoryEvent {
        override val kind get() = TokenHistoryKind.CONFIG_UPDATE
    }

    companion object {
        /** The `event` object of an entry whose `type` is [type]. */
        internal fun fromJson(type: String, event: JsonObject): TokenHistoryEvent = when (type) {
            "mint" -> Mint(event.amount("amount"), event.identifier("recipientId"), event.string("note"))
            "burn" -> Burn(event.amount("amount"), event.identifier("burnFromId"), event.string("note"))
            "transfer" -> Transfer(
                amount = event.amount("amount"),
                recipientId = event.identifier("recipientId"),
                publicNote = event.string("publicNote"),
                sharedEncryptedNote = (event["sharedEncryptedNote"] as? JsonObject)?.let {
                    TokenHistorySharedEncryptedNote(
                        it.unsignedNumber("senderKeyIndex").toLong(),
                        it.unsignedNumber("recipientKeyIndex").toLong(),
                        it.hexBytes("data"),
                    )
                },
                personalEncryptedNote = (event["personalEncryptedNote"] as? JsonObject)?.let {
                    TokenHistoryPersonalEncryptedNote(
                        it.unsignedNumber("rootEncryptionKeyIndex").toLong(),
                        it.unsignedNumber("derivationEncryptionKeyIndex").toLong(),
                        it.hexBytes("data"),
                    )
                },
            )
            "claim" -> Claim(
                amount = event.amount("amount"),
                recipientId = event.identifier("recipientId"),
                distribution = event.named("distribution", TokenHistoryClaimDistribution.entries) { it.wireName },
                recipientKind = event.named("recipientKind", TokenHistoryClaimRecipientKind.entries) { it.wireName },
                note = event.string("note"),
            )
            "directPricing" -> DirectPricing(
                priceSchedule = (event["priceSchedule"] as? JsonObject)?.let(::priceSchedule),
                note = event.string("note"),
            )
            "directPurchase" -> DirectPurchase(event.amount("amount"), event.amount("totalCost"))
            "freeze" -> Freeze(event.identifier("frozenIdentityId"), event.string("note"))
            "unfreeze" -> Unfreeze(event.identifier("frozenIdentityId"), event.string("note"))
            "destroyFrozenFunds" -> DestroyFrozenFunds(
                event.identifier("frozenIdentityId"),
                event.amount("amount"),
                event.string("note"),
            )
            "emergencyAction" -> EmergencyAction(
                when (val action = event.string("action")) {
                    "pause" -> TokenHistoryEmergencyAction.PAUSE
                    "resume" -> TokenHistoryEmergencyAction.RESUME
                    else -> fail("unknown token emergency action $action")
                },
                event.string("note"),
            )
            "configUpdate" -> ConfigUpdate(
                changeItemType = event.unsignedNumber("changeItemType").toInt(),
                description = event.string("description") ?: fail("configUpdate has no description"),
                note = event.string("note"),
            )
            else -> fail("unknown token history event type $type")
        }

        private fun priceSchedule(schedule: JsonObject): TokenHistoryPriceSchedule =
            when (val kind = schedule.string("kind")) {
                "singlePrice" -> TokenHistoryPriceSchedule.SinglePrice(schedule.amount("price"))
                "setPrices" -> TokenHistoryPriceSchedule.SetPrices(
                    (schedule["tiers"] as? JsonArray ?: fail("setPrices has no tiers")).map {
                        val tier = it as? JsonObject ?: fail("a price tier is not an object")
                        TokenPriceTier(minimumAmount = tier.amount("amount"), pricePerToken = tier.amount("price"))
                    },
                )
                else -> fail("unknown token price schedule kind $kind")
            }
    }
}

// MARK: - Wallet-bound reads (Swift `ManagedPlatformWallet` token history extension)

/**
 * One page of the [kind] events of the token [tokenId], newest first.
 *
 * Pass `startAfter = null` for the first page and the returned
 * [TokenHistoryPage.nextStartAfter] for each one after it, with the same
 * [limit] (0 is the platform's cap of 100). A token that records nothing
 * reads as an empty page.
 *
 * Throws the wallet's error for a kind the token history contract does not
 * index by date alone (see [TokenHistoryKind.isIndexedByDate]) and on a
 * network below protocol version 14. Port of Swift
 * `ManagedPlatformWallet.tokenHistory(tokenId:kind:startAfter:limit:)`.
 */
suspend fun Tokens.history(
    tokenId: ByteArray,
    kind: TokenHistoryKind,
    startAfter: ByteArray? = null,
    limit: Int = 0,
): TokenHistoryPage = gate.op {
    TokenHistoryPage.fromJson(
        mapNativeErrors { TokenHistoryNative.byDate(walletHandle, tokenId, kind.value, startAfter, limit) },
    )
}

/**
 * One page of the [kind] events of the token [tokenId] that the identity
 * [identityId] caused ([TokenHistoryRole.ACTOR]) or that name it
 * ([TokenHistoryRole.SUBJECT]), newest first. Pages as the read by date
 * does. Throws the wallet's error for a (kind, role) pair the token history
 * contract has no index for. Port of Swift
 * `tokenHistory(tokenId:kind:role:identityId:startAfter:limit:)`.
 */
suspend fun Tokens.history(
    tokenId: ByteArray,
    kind: TokenHistoryKind,
    role: TokenHistoryRole,
    identityId: ByteArray,
    startAfter: ByteArray? = null,
    limit: Int = 0,
): TokenHistoryPage = gate.op {
    TokenHistoryPage.fromJson(
        mapNativeErrors {
            TokenHistoryNative.byIdentity(walletHandle, tokenId, kind.value, role.value, identityId, startAfter, limit)
        },
    )
}

/**
 * One page of the pauses or of the resumptions of the token [tokenId],
 * newest first. Pages as the read by date does. Port of Swift
 * `tokenEmergencyActionHistory(tokenId:action:startAfter:limit:)`.
 */
suspend fun Tokens.emergencyActionHistory(
    tokenId: ByteArray,
    action: TokenHistoryEmergencyAction,
    startAfter: ByteArray? = null,
    limit: Int = 0,
): TokenHistoryPage = gate.op {
    TokenHistoryPage.fromJson(
        mapNativeErrors {
            TokenHistoryNative.emergencyActions(walletHandle, tokenId, action.value, startAfter, limit)
        },
    )
}

/**
 * One page of the updates of one configuration item of the token [tokenId],
 * newest first. [changeItemType] is the item's number in rs-dpp
 * (`TokenConfigurationChangeItem::u8_item_index`), the one a
 * [TokenHistoryEvent.ConfigUpdate] carries; a number no update has reads as
 * an empty page. This number is not the `tag` a configuration update is sent
 * with ([TokenConfigChange.tag]): the two numberings differ. Port of Swift
 * `tokenConfigUpdateHistory(tokenId:changeItemType:startAfter:limit:)`.
 */
suspend fun Tokens.configUpdateHistory(
    tokenId: ByteArray,
    changeItemType: Int,
    startAfter: ByteArray? = null,
    limit: Int = 0,
): TokenHistoryPage = gate.op {
    TokenHistoryPage.fromJson(
        mapNativeErrors {
            TokenHistoryNative.configUpdates(walletHandle, tokenId, changeItemType, startAfter, limit)
        },
    )
}

// MARK: - Decoding helpers

private fun fail(message: String): Nothing = throw IllegalArgumentException("token history JSON: $message")

private fun bytesEqual(a: ByteArray?, b: ByteArray?): Boolean =
    if (a == null) b == null else b != null && a.contentEquals(b)

private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it) }

private fun JsonObject.string(key: String): String? =
    when (val value = this[key]) {
        null, is JsonNull -> null
        is JsonPrimitive -> if (value.isString) value.content else fail("$key is not a string")
        else -> fail("$key is not a string")
    }

/** A token amount or a number of credits, sent as a JSON string. */
private fun JsonObject.amount(key: String): ULong {
    val text = string(key) ?: fail("$key is missing")
    return text.toULongOrNull() ?: fail("$key is not an unsigned 64-bit amount: $text")
}

/** An unsigned JSON number. */
private fun JsonObject.unsignedNumber(key: String): ULong {
    val value = this[key] as? JsonPrimitive ?: fail("$key is missing")
    if (value.isString) fail("$key is not a number")
    return value.content.toULongOrNull() ?: fail("$key is not an unsigned number: ${value.content}")
}

private fun JsonObject.identifier(key: String): ByteArray {
    val text = string(key) ?: fail("$key is missing")
    return base58Identifier(text) ?: fail("$key is not a base58 32-byte identifier: $text")
}

private fun JsonObject.optionalIdentifier(key: String): ByteArray? = string(key)?.let {
    base58Identifier(it) ?: fail("$key is not a base58 32-byte identifier: $it")
}

private fun JsonObject.hexBytes(key: String): ByteArray {
    val text = string(key) ?: fail("$key is missing")
    if (text.length % 2 != 0) fail("$key is not hex")
    return ByteArray(text.length / 2) { i ->
        val hi = Character.digit(text[2 * i], 16)
        val lo = Character.digit(text[2 * i + 1], 16)
        if (hi < 0 || lo < 0) fail("$key is not hex")
        ((hi shl 4) or lo).toByte()
    }
}

private fun <T> JsonObject.named(key: String, cases: List<T>, name: (T) -> String): T {
    val text = string(key) ?: fail("$key is missing")
    return cases.firstOrNull { name(it) == text } ?: fail("unknown $key $text")
}

private const val BASE58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
private val FIFTY_EIGHT = BigInteger.valueOf(58)

/** Plain base58 (the form DPP writes an `Identifier` in) of exactly 32 bytes, or `null`. */
internal fun base58Identifier(text: String): ByteArray? {
    if (text.isEmpty()) return null
    var value = BigInteger.ZERO
    for (c in text) {
        val digit = BASE58_ALPHABET.indexOf(c)
        if (digit < 0) return null
        value = value.multiply(FIFTY_EIGHT).add(BigInteger.valueOf(digit.toLong()))
    }
    val leadingZeros = text.takeWhile { it == '1' }.length
    val magnitude = value.toByteArray().dropWhile { it == 0.toByte() }
    val bytes = ByteArray(leadingZeros) + magnitude.toByteArray()
    return bytes.takeIf { it.size == 32 }
}
