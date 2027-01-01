@file:OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)

package org.dashfoundation.dashsdk.batch

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonClassDiscriminator
import kotlinx.serialization.json.JsonObject
import org.dashfoundation.dashsdk.documents.DocumentActionFeeAgreement

/** Collects a single ordered list. Rust builds and signs the whole batch. */
class BatchBuilder {
    private val items = mutableListOf<BatchItem>()

    fun add(item: BatchItem) = apply { items.add(item) }

    fun build(): List<BatchItem> = items.toList()
}

/**
 * Identifiers are base58, entropy is hex, and prices are credits.
 * Use the complete property object for a replacement. A null price schedule
 * stops direct purchases. The SDK assigns all contract nonces. A document item whose type
 * charges an action fee for it must carry its `actionFeeAgreement` ([DocumentActionFeeAgreement]).
 */
@Serializable
@JsonClassDiscriminator("kind")
sealed interface BatchItem {
    @Serializable
    @SerialName("document_create")
    data class DocumentCreate(
        val contractId: String,
        val documentType: String,
        val properties: JsonObject,
        val entropy: String? = null,
        val contestFund: ULong? = null,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("document_replace")
    data class DocumentReplace(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val properties: JsonObject,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("document_delete")
    data class DocumentDelete(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("document_transfer")
    data class DocumentTransfer(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val recipientId: String,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("document_update_price")
    data class DocumentUpdatePrice(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val price: ULong,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("document_purchase")
    data class DocumentPurchase(
        val contractId: String,
        val documentType: String,
        val documentId: String,
        val price: ULong,
        val payment: TokenPaymentInfo? = null,
        val actionFeeAgreement: DocumentActionFeeAgreement? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_mint")
    data class TokenMint(
        val contractId: String,
        val tokenPosition: UShort,
        val amount: ULong,
        val recipientId: String? = null,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_burn")
    data class TokenBurn(
        val contractId: String,
        val tokenPosition: UShort,
        val amount: ULong,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_transfer")
    data class TokenTransfer(
        val contractId: String,
        val tokenPosition: UShort,
        val amount: ULong,
        val recipientId: String,
        val publicNote: String? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_freeze")
    data class TokenFreeze(
        val contractId: String,
        val tokenPosition: UShort,
        val identityId: String,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_unfreeze")
    data class TokenUnfreeze(
        val contractId: String,
        val tokenPosition: UShort,
        val identityId: String,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_destroy_frozen_funds")
    data class TokenDestroyFrozenFunds(
        val contractId: String,
        val tokenPosition: UShort,
        val identityId: String,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_claim")
    data class TokenClaim(
        val contractId: String,
        val tokenPosition: UShort,
        val distribution: TokenDistribution,
        val publicNote: String? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_emergency_action")
    data class TokenEmergencyAction(
        val contractId: String,
        val tokenPosition: UShort,
        val action: EmergencyAction,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_set_price")
    data class TokenSetPrice(
        val contractId: String,
        val tokenPosition: UShort,
        val pricing: TokenPricing?,
        val publicNote: String? = null,
        val group: GroupActionInfo? = null,
    ) : BatchItem

    @Serializable
    @SerialName("token_direct_purchase")
    data class TokenDirectPurchase(
        val contractId: String,
        val tokenPosition: UShort,
        val amount: ULong,
        val totalAgreedPrice: ULong,
    ) : BatchItem
}

@Serializable
data class TokenPaymentInfo(
    val tokenContractPosition: UShort,
    val paymentTokenContractId: String? = null,
    val minimumTokenCost: ULong? = null,
    val maximumTokenCost: ULong? = null,
    val gasFeesPaidBy: GasFeesPaidBy = GasFeesPaidBy.DocumentOwner,
)

@Serializable
enum class GasFeesPaidBy {
    @SerialName("document_owner") DocumentOwner,
    @SerialName("contract_owner") ContractOwner,
    @SerialName("prefer_contract_owner") PreferContractOwner,
}

@Serializable
data class GroupActionInfo(val position: UShort, val proposer: Boolean, val actionId: String? = null)

@Serializable
enum class TokenDistribution {
    @SerialName("pre_programmed") PreProgrammed,
    @SerialName("perpetual") Perpetual,
    @SerialName("once_per_identity") OncePerIdentity,
}

@Serializable
enum class EmergencyAction {
    @SerialName("pause") Pause,
    @SerialName("resume") Resume,
}

@Serializable
data class TokenPriceTier(val amount: ULong, val price: ULong)

@Serializable
sealed interface TokenPricing {
    @Serializable
    @SerialName("single_price")
    data class SinglePrice(val price: ULong) : TokenPricing

    @Serializable
    @SerialName("set_prices")
    data class SetPrices(val prices: List<TokenPriceTier>) : TokenPricing
}
