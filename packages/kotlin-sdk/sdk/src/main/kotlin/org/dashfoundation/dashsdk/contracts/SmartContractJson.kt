package org.dashfoundation.dashsdk.contracts

import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encodeToString
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import org.dashfoundation.dashsdk.errors.DashSdkError

/** Reads and writes the JSON the smart contract calls of the FFI exchange. */
internal object SmartContractJson {
    val json = Json { ignoreUnknownKeys = true }

    inline fun <reified T> encode(value: T): String = json.encodeToString(value)

    inline fun <reified T> decode(text: String): T = try {
        json.decodeFromString<T>(text)
    } catch (error: IllegalArgumentException) {
        throw DashSdkError.SerializationError("Malformed ${T::class.simpleName}: ${error.message}")
    }
}

/**
 * The form serde gives an enum without a tag of its own: the name of the variant, or an object
 * whose one member, named after the variant, holds its content.
 */
internal abstract class VariantSerializer<T : Any> : KSerializer<T> {
    override val descriptor: SerialDescriptor = JsonElement.serializer().descriptor

    protected abstract fun name(value: T): String
    protected abstract fun content(json: Json, value: T): JsonElement?
    protected abstract fun read(json: Json, name: String, content: JsonElement?): T?

    override fun serialize(encoder: Encoder, value: T) {
        encoder as JsonEncoder
        val name = name(value)
        val content = content(encoder.json, value)
        encoder.encodeJsonElement(
            if (content == null) JsonPrimitive(name) else JsonObject(mapOf(name to content)),
        )
    }

    override fun deserialize(decoder: Decoder): T {
        decoder as JsonDecoder
        val element = decoder.decodeJsonElement()
        val (name, content) = when (element) {
            is JsonPrimitive -> element.content to null
            is JsonObject -> element.entries.singleOrNull()?.toPair()
            else -> null
        } ?: throw SerializationException("Expected one variant, got $element")
        return read(decoder.json, name, content)
            ?: throw SerializationException("Unknown variant $element")
    }
}

internal object ContractTokenDepositsSerializer : VariantSerializer<ContractTokenDeposits>() {
    override fun name(value: ContractTokenDeposits) = when (value) {
        ContractTokenDeposits.None -> "none"
        ContractTokenDeposits.Any -> "any"
        is ContractTokenDeposits.Listed -> "listed"
    }

    override fun content(json: Json, value: ContractTokenDeposits) =
        (value as? ContractTokenDeposits.Listed)?.let { json.encodeToJsonElement(it.tokenIds) }

    override fun read(json: Json, name: String, content: JsonElement?) = when {
        name == "none" && content == null -> ContractTokenDeposits.None
        name == "any" && content == null -> ContractTokenDeposits.Any
        name == "listed" && content != null ->
            ContractTokenDeposits.Listed(json.decodeFromJsonElement(content))
        else -> null
    }
}

internal object ReceiptPolicySerializer : VariantSerializer<ContractManifest.ReceiptPolicy>() {
    override fun name(value: ContractManifest.ReceiptPolicy) = when (value) {
        ContractManifest.ReceiptPolicy.Keep -> "keep"
        ContractManifest.ReceiptPolicy.Discard -> "discard"
        is ContractManifest.ReceiptPolicy.KeepFor -> "keepFor"
    }

    override fun content(json: Json, value: ContractManifest.ReceiptPolicy) =
        (value as? ContractManifest.ReceiptPolicy.KeepFor)
            ?.let { json.encodeToJsonElement(it.milliseconds) }

    override fun read(json: Json, name: String, content: JsonElement?) = when {
        name == "keep" && content == null -> ContractManifest.ReceiptPolicy.Keep
        name == "discard" && content == null -> ContractManifest.ReceiptPolicy.Discard
        name == "keepFor" && content != null ->
            ContractManifest.ReceiptPolicy.KeepFor(json.decodeFromJsonElement(content))
        else -> null
    }
}

internal object ContractJobOnFailureSerializer : VariantSerializer<ContractJobOnFailure>() {
    override fun name(value: ContractJobOnFailure) = when (value) {
        ContractJobOnFailure.Drop -> "drop"
        ContractJobOnFailure.Skip -> "skip"
        is ContractJobOnFailure.Retry -> "retry"
    }

    override fun content(json: Json, value: ContractJobOnFailure) =
        (value as? ContractJobOnFailure.Retry)?.let { json.encodeToJsonElement(it) }

    override fun read(json: Json, name: String, content: JsonElement?) = when {
        name == "drop" && content == null -> ContractJobOnFailure.Drop
        name == "skip" && content == null -> ContractJobOnFailure.Skip
        name == "retry" && content != null ->
            json.decodeFromJsonElement<ContractJobOnFailure.Retry>(content)
        else -> null
    }
}
