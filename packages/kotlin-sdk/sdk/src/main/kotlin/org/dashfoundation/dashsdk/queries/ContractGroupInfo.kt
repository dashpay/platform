package org.dashfoundation.dashsdk.queries

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * A contract group's stored information, as [Groups.contractGroupInfo] reads it with a proof:
 * the JSON rs-sdk-ffi's `dash_sdk_contract_group_get_info` writes
 * (`group/queries/contract_group_info.rs`), decoded one to one. Swift returns the same JSON as
 * a dictionary (`SDK.getContractGroupInfo`).
 *
 * Ids are base58, as the FFI writes them and as every other query here takes them.
 */
@Serializable
data class ContractGroupInfo(
    /** The identity that owns the group. */
    val ownerId: String,
    /**
     * The identities that administer the group besides its owner; empty for a group with a
     * single owner. Administrators can add contracts to the group without the key holder's
     * approval.
     */
    val adminIds: List<String>,
    /** The group's name, or null when it has none. */
    val name: String? = null,
    /** The group's description, or null when it has none. */
    val description: String? = null,
) {
    companion object {
        /** Ignores keys a newer rs-sdk-ffi adds, as Swift's dictionary does. */
        private val json = Json { ignoreUnknownKeys = true }

        /**
         * [answer], the JSON `dash_sdk_contract_group_get_info` wrote, decoded; null stays
         * null (the proof shows no such group). An answer that does not decode is an error,
         * never an empty group.
         */
        internal fun decode(answer: String?): ContractGroupInfo? {
            if (answer == null) return null
            return try {
                json.decodeFromString(serializer(), answer)
            } catch (e: IllegalArgumentException) {
                // SerializationException, and a missing or mistyped field, are both this.
                throw DashSdkError.SerializationError(
                    "dash_sdk_contract_group_get_info answer did not decode: ${e.message}",
                    e,
                )
            }
        }
    }
}
