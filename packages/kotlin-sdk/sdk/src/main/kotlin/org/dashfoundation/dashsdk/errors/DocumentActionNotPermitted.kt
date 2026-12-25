package org.dashfoundation.dashsdk.errors

import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** Document permission refusal, mirroring SwiftDashSDK's DocumentActionNotPermitted.swift. Both ids are base58. */
data class DocumentActionNotPermitted(
    val documentId: String,
    val documentTypeName: String,
    val action: String,
    val actorId: String,
    val reason: Reason,
) {
    enum class Reason { FIELDS_NOT_GRANTED, NOT_PERMITTED }

    internal companion object {
        const val CONSENSUS_CODE = 40156

        fun decode(detail: String?): DocumentActionNotPermitted? {
            if (detail == null) return null
            return try {
                decode(Json.parseToJsonElement(detail))
            } catch (_: SerializationException) {
                null
            }
        }

        fun decode(fields: JsonElement?): DocumentActionNotPermitted? {
            if (fields !is JsonObject) return null
            fun string(key: String) = (fields[key] as? JsonPrimitive)?.takeIf { it.isString }?.content
            if (string("type") != "documentActionNotPermitted") return null
            return DocumentActionNotPermitted(
                documentId = string("documentId") ?: return null,
                documentTypeName = string("documentTypeName") ?: return null,
                action = string("action") ?: return null,
                actorId = string("actorId") ?: return null,
                reason = when (string("reason")) {
                    "FieldsNotGranted" -> Reason.FIELDS_NOT_GRANTED
                    "NotPermitted" -> Reason.NOT_PERMITTED
                    else -> return null
                },
            )
        }
    }
}
