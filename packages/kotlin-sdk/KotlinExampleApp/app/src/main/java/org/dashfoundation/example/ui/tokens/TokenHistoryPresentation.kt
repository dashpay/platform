package org.dashfoundation.example.ui.tokens

import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.dashsdk.tokens.TokenHistoryClaimDistribution
import org.dashfoundation.dashsdk.tokens.TokenHistoryClaimRecipientKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryEmergencyAction
import org.dashfoundation.dashsdk.tokens.TokenHistoryEntry
import org.dashfoundation.dashsdk.tokens.TokenHistoryEvent
import org.dashfoundation.dashsdk.tokens.TokenHistoryKind
import org.dashfoundation.dashsdk.tokens.TokenHistoryPriceSchedule
import org.dashfoundation.dashsdk.tokens.TokenHistoryRole
import org.dashfoundation.example.services.tokens.TokenAmounts
import org.dashfoundation.example.ui.contracts.moderation.moderationDate
import org.dashfoundation.example.util.Base58

// The token history screen's wording and the mapping of its inputs to a read.
// Port of
// `packages/swift-sdk/SwiftExampleApp/SwiftExampleApp/Views/TokenHistory/TokenHistoryPresentation.swift`.
// It shows what the wallet returned: no sorting, filtering or merging.

/** One token history read the screen can ask the wallet for: each case is one `Tokens` call. */
internal sealed interface TokenHistoryQuery {
    data class ByDate(val kind: TokenHistoryKind) : TokenHistoryQuery

    /** [identityIdHex] is the 32-byte id as hex, so equal queries compare equal. */
    data class ByIdentity(
        val kind: TokenHistoryKind,
        val role: TokenHistoryRole,
        val identityIdHex: String,
    ) : TokenHistoryQuery

    data class EmergencyAction(val action: TokenHistoryEmergencyAction) : TokenHistoryQuery
    data class ConfigUpdate(val changeItemType: Int) : TokenHistoryQuery
}

/** A read and its page size. A change of either starts the list over. */
internal data class TokenHistoryRequest(val query: TokenHistoryQuery, val limit: Int)

/** How the screen lists events. */
internal enum class TokenHistoryListing(val title: String) {
    BY_DATE("By date"),
    BY_IDENTITY("By identity"),
}

/**
 * Which reads the Rust wallet says each kind has. The app keeps no table of
 * its own: every answer is [TokenHistoryKind.isIndexedByDate] or
 * [TokenHistoryKind.isIndexedByIdentity].
 */
internal data class TokenHistoryKindSupport(
    val byDate: Set<TokenHistoryKind>,
    val byActor: Set<TokenHistoryKind>,
    val bySubject: Set<TokenHistoryKind>,
) {
    companion object {
        /**
         * Ask the wallet about every kind. A kind whose question fails is
         * offered anyway, so the read's own refusal is what the user sees.
         */
        fun load(
            isIndexedByDate: (TokenHistoryKind) -> Boolean = { it.isIndexedByDate() },
            isIndexedByIdentity: (TokenHistoryKind, TokenHistoryRole) -> Boolean =
                { kind, role -> kind.isIndexedByIdentity(role) },
        ): TokenHistoryKindSupport {
            fun offered(ask: (TokenHistoryKind) -> Boolean) =
                TokenHistoryKind.entries.filterTo(LinkedHashSet()) { runCatching { ask(it) }.getOrDefault(true) }
            return TokenHistoryKindSupport(
                byDate = offered(isIndexedByDate),
                byActor = offered { isIndexedByIdentity(it, TokenHistoryRole.ACTOR) },
                bySubject = offered { isIndexedByIdentity(it, TokenHistoryRole.SUBJECT) },
            )
        }
    }
}

/** One labelled value of a history row. */
internal data class TokenHistoryField(val label: String, val value: String, val monospaced: Boolean = false)

/** What the form's inputs amount to: a read, or what is still missing. */
internal sealed interface TokenHistoryDraft {
    data class Ready(val request: TokenHistoryRequest) : TokenHistoryDraft
    data class NeedsInput(val text: String) : TokenHistoryDraft
}

internal object TokenHistoryUi {
    val pageSizes = listOf(1, 5, 25, 100)
    const val DEFAULT_PAGE_SIZE = 25

    fun kindName(kind: TokenHistoryKind): String = when (kind) {
        TokenHistoryKind.MINT -> "Mint"
        TokenHistoryKind.BURN -> "Burn"
        TokenHistoryKind.TRANSFER -> "Transfer"
        TokenHistoryKind.CLAIM -> "Claim"
        TokenHistoryKind.DIRECT_PRICING -> "Direct pricing"
        TokenHistoryKind.DIRECT_PURCHASE -> "Direct purchase"
        TokenHistoryKind.FREEZE -> "Freeze"
        TokenHistoryKind.UNFREEZE -> "Unfreeze"
        TokenHistoryKind.DESTROY_FROZEN_FUNDS -> "Destroy frozen funds"
        TokenHistoryKind.EMERGENCY_ACTION -> "Emergency action"
        TokenHistoryKind.CONFIG_UPDATE -> "Config update"
    }

    fun roleName(role: TokenHistoryRole): String = when (role) {
        TokenHistoryRole.ACTOR -> "Actor"
        TokenHistoryRole.SUBJECT -> "Subject"
    }

    fun actionName(action: TokenHistoryEmergencyAction): String = when (action) {
        TokenHistoryEmergencyAction.PAUSE -> "Pause"
        TokenHistoryEmergencyAction.RESUME -> "Resume"
    }

    /**
     * The kinds the kind picker offers. By date: the kinds the wallet reads by
     * date, and the two that have a call of their own (emergency actions and
     * config updates). By identity: the kinds the wallet reads by an identity
     * in [role]. Without [support] every kind is offered.
     */
    fun offeredKinds(
        listing: TokenHistoryListing,
        role: TokenHistoryRole,
        support: TokenHistoryKindSupport?,
    ): List<TokenHistoryKind> {
        support ?: return TokenHistoryKind.entries
        return when (listing) {
            TokenHistoryListing.BY_DATE -> TokenHistoryKind.entries.filter {
                it in support.byDate || it == TokenHistoryKind.EMERGENCY_ACTION ||
                    it == TokenHistoryKind.CONFIG_UPDATE
            }
            TokenHistoryListing.BY_IDENTITY -> {
                val kinds = if (role == TokenHistoryRole.ACTOR) support.byActor else support.bySubject
                TokenHistoryKind.entries.filter { it in kinds }
            }
        }
    }

    /**
     * The read the form's inputs ask for. Only what cannot be handed to the
     * wallet at all is caught here (text that is not base58, or not a number);
     * every other refusal is the wallet's.
     */
    @Suppress("LongParameterList")
    fun draft(
        listing: TokenHistoryListing,
        kind: TokenHistoryKind,
        role: TokenHistoryRole,
        identityText: String,
        action: TokenHistoryEmergencyAction,
        changeItemTypeText: String,
        limit: Int,
    ): TokenHistoryDraft {
        if (listing == TokenHistoryListing.BY_IDENTITY) {
            val trimmed = identityText.trim()
            if (trimmed.isEmpty()) return TokenHistoryDraft.NeedsInput("Enter an identity ID and tap Load.")
            val identityId = trimmed.takeIf { it.length <= MAX_IDENTITY_TEXT }?.let(Base58::decode)
                ?: return TokenHistoryDraft.NeedsInput("The identity ID is not base58 text.")
            val hex = identityId.joinToString("") { "%02x".format(it) }
            return ready(TokenHistoryQuery.ByIdentity(kind, role, hex), limit)
        }
        return when (kind) {
            TokenHistoryKind.EMERGENCY_ACTION -> ready(TokenHistoryQuery.EmergencyAction(action), limit)
            TokenHistoryKind.CONFIG_UPDATE -> {
                val trimmed = changeItemTypeText.trim()
                if (trimmed.isEmpty()) {
                    return TokenHistoryDraft.NeedsInput("Enter a change item type number and tap Load.")
                }
                // The wallet call takes the number as a u8.
                val number = trimmed.toUByteOrNull()
                    ?: return TokenHistoryDraft.NeedsInput("The change item type is a number from 0 to 255.")
                ready(TokenHistoryQuery.ConfigUpdate(number.toInt()), limit)
            }
            else -> ready(TokenHistoryQuery.ByDate(kind), limit)
        }
    }

    private fun ready(query: TokenHistoryQuery, limit: Int) =
        TokenHistoryDraft.Ready(TokenHistoryRequest(query, limit))

    fun emptyText(kind: TokenHistoryKind): String = "No ${kindName(kind).lowercase()} events returned."

    /**
     * The token's own history-keeping flag for [kind], as its contract was
     * stored; null for a kind the token configuration has no flag for.
     */
    fun keepsHistoryFlag(kind: TokenHistoryKind, token: TokenEntity): Boolean? = when (kind) {
        TokenHistoryKind.MINT -> token.keepsMintingHistory
        TokenHistoryKind.BURN -> token.keepsBurningHistory
        TokenHistoryKind.TRANSFER -> token.keepsTransferHistory
        TokenHistoryKind.FREEZE, TokenHistoryKind.UNFREEZE -> token.keepsFreezingHistory
        TokenHistoryKind.DIRECT_PRICING -> token.keepsDirectPricingHistory
        TokenHistoryKind.DIRECT_PURCHASE -> token.keepsDirectPurchaseHistory
        TokenHistoryKind.CLAIM, TokenHistoryKind.DESTROY_FROZEN_FUNDS,
        TokenHistoryKind.EMERGENCY_ACTION, TokenHistoryKind.CONFIG_UPDATE,
        -> null
    }

    /**
     * The line under an empty list when the token's stored configuration says
     * it keeps no history of [kind]; null otherwise.
     */
    fun notKeptText(kind: TokenHistoryKind, token: TokenEntity): String? =
        if (keepsHistoryFlag(kind, token) == false) {
            "This token's configuration does not keep ${kindName(kind).lowercase()} history."
        } else {
            null
        }

    fun rowTag(entry: TokenHistoryEntry): String =
        "tokenHistory.row.${Base58.encode(entry.documentId).take(8)}"

    /** The row's first line: the kind, and the token amount when the event has one. */
    fun headline(entry: TokenHistoryEntry, decimals: Int): String {
        val name = kindName(entry.event.kind)
        val amount = amount(entry.event) ?: return name
        return "$name ${TokenAmounts.format(amount, decimals)}"
    }

    fun amount(event: TokenHistoryEvent): ULong? = when (event) {
        is TokenHistoryEvent.Mint -> event.amount
        is TokenHistoryEvent.Burn -> event.amount
        is TokenHistoryEvent.Transfer -> event.amount
        is TokenHistoryEvent.Claim -> event.amount
        is TokenHistoryEvent.DirectPurchase -> event.amount
        is TokenHistoryEvent.DestroyFrozenFunds -> event.amount
        is TokenHistoryEvent.DirectPricing, is TokenHistoryEvent.Freeze, is TokenHistoryEvent.Unfreeze,
        is TokenHistoryEvent.EmergencyAction, is TokenHistoryEvent.ConfigUpdate,
        -> null
    }

    /**
     * Every value of [entry], in the order shown: the event's own fields, then
     * who caused it and where it was recorded.
     */
    fun fields(
        entry: TokenHistoryEntry,
        decimals: Int,
        formatDate: (ULong) -> String = { moderationDate(it.toLong()) },
    ): List<TokenHistoryField> = eventFields(entry.event, decimals) + listOf(
        id("Actor", entry.actorId),
        TokenHistoryField("Time", formatDate(entry.createdAtMs)),
        TokenHistoryField("Block", "${entry.blockHeight}"),
    )

    @Suppress("CyclomaticComplexMethod")
    private fun eventFields(event: TokenHistoryEvent, decimals: Int): List<TokenHistoryField> = buildList {
        fun note(text: String?, label: String = "Note") {
            text?.let { add(TokenHistoryField(label, it)) }
        }
        when (event) {
            is TokenHistoryEvent.Mint -> {
                add(id("Recipient", event.recipientId))
                note(event.note)
            }
            is TokenHistoryEvent.Burn -> {
                add(id("Burned from", event.burnFromId))
                note(event.note)
            }
            is TokenHistoryEvent.Transfer -> {
                add(id("Recipient", event.recipientId))
                note(event.publicNote, "Public note")
                event.sharedEncryptedNote?.let {
                    add(
                        TokenHistoryField(
                            "Shared encrypted note",
                            "${it.data.size} bytes, sender key ${it.senderKeyIndex}, " +
                                "recipient key ${it.recipientKeyIndex}",
                        ),
                    )
                }
                event.personalEncryptedNote?.let {
                    add(
                        TokenHistoryField(
                            "Personal encrypted note",
                            "${it.data.size} bytes, root key ${it.rootEncryptionKeyIndex}, " +
                                "derivation key ${it.derivationEncryptionKeyIndex}",
                        ),
                    )
                }
            }
            is TokenHistoryEvent.Claim -> {
                add(id("Recipient", event.recipientId))
                add(TokenHistoryField("Distribution", distributionName(event.distribution)))
                add(TokenHistoryField("Recipient kind", recipientKindName(event.recipientKind)))
                note(event.note)
            }
            is TokenHistoryEvent.DirectPricing -> {
                when (val schedule = event.priceSchedule) {
                    null -> add(TokenHistoryField("Price", "Direct purchase off"))
                    is TokenHistoryPriceSchedule.SinglePrice ->
                        add(TokenHistoryField("Price", "${schedule.price} credits per base unit"))
                    is TokenHistoryPriceSchedule.SetPrices -> schedule.tiers.forEach { tier ->
                        add(
                            TokenHistoryField(
                                "Price from ${TokenAmounts.format(tier.minimumAmount, decimals)}",
                                "${tier.pricePerToken} credits per base unit",
                            ),
                        )
                    }
                }
                note(event.note)
            }
            is TokenHistoryEvent.DirectPurchase ->
                add(TokenHistoryField("Total cost", "${event.totalCost} credits"))
            is TokenHistoryEvent.Freeze -> {
                add(id("Frozen identity", event.frozenIdentityId))
                note(event.note)
            }
            is TokenHistoryEvent.Unfreeze -> {
                add(id("Frozen identity", event.frozenIdentityId))
                note(event.note)
            }
            is TokenHistoryEvent.DestroyFrozenFunds -> {
                add(id("Frozen identity", event.frozenIdentityId))
                note(event.note)
            }
            is TokenHistoryEvent.EmergencyAction -> {
                add(TokenHistoryField("Action", actionName(event.action)))
                note(event.note)
            }
            is TokenHistoryEvent.ConfigUpdate -> {
                add(TokenHistoryField("Change", event.description))
                add(TokenHistoryField("Change item type", "${event.changeItemType}"))
                note(event.note)
            }
        }
    }

    private fun id(label: String, value: ByteArray) =
        TokenHistoryField(label, Base58.encode(value), monospaced = true)

    private fun distributionName(distribution: TokenHistoryClaimDistribution): String = when (distribution) {
        TokenHistoryClaimDistribution.PRE_PROGRAMMED -> "Pre-programmed"
        TokenHistoryClaimDistribution.PERPETUAL -> "Perpetual"
        TokenHistoryClaimDistribution.ONCE_PER_IDENTITY -> "Once per identity"
    }

    private fun recipientKindName(kind: TokenHistoryClaimRecipientKind): String = when (kind) {
        TokenHistoryClaimRecipientKind.IDENTITY -> "Identity"
        TokenHistoryClaimRecipientKind.CONTRACT_OWNER -> "Contract owner"
        TokenHistoryClaimRecipientKind.EVONODE -> "Evonode"
    }

    /** Decoding base58 grows with the square of the length: refuse a pasted document before it. */
    private const val MAX_IDENTITY_TEXT = 128
}
