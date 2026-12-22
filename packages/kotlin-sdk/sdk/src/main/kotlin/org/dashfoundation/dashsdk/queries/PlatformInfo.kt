package org.dashfoundation.dashsdk.queries

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.PlatformInfoNative
import org.dashfoundation.dashsdk.wallet.op

// Platform information calls the Swift SDK has on `SDK`
// (`FFI/PlatformQueryExtensions.swift`): the cached protocol version
// observation, the Platform status and the finalized epoch infos. Kept in
// their own file as extensions of [Sdk], as the Swift SDK keeps them in an
// extension of `SDK`.

/**
 * The SDK's protocol version observation: port of Swift `ProtocolVersionInfo`,
 * decoded from the JSON `dash_sdk_get_protocol_version_info` writes.
 *
 * @property verifiedVersion the highest protocol version a proved response
 *   showed so far; null before any.
 * @property effectiveVersion the version the SDK builds and verifies with now.
 * @property maximumSupportedVersion the highest version this SDK supports.
 * @property newerProtocolAvailable whether Platform runs a version newer than
 *   this SDK supports.
 */
@Serializable
data class ProtocolVersionInfo(
    val verifiedVersion: Long? = null,
    val effectiveVersion: Long,
    val maximumSupportedVersion: Long,
    val newerProtocolAvailable: Boolean,
) {
    internal companion object {
        private val json = Json { ignoreUnknownKeys = true }

        fun fromJson(text: String): ProtocolVersionInfo = json.decodeFromString(serializer(), text)
    }
}

/**
 * The SDK's cached protocol version observation, read without a network
 * request: port of Swift `SDK.protocolVersionInfo()`, over
 * `dash_sdk_get_protocol_version_info`. Ordinary proved queries fill it.
 */
suspend fun Sdk.protocolVersionInfo(): ProtocolVersionInfo = queryGate.op {
    ProtocolVersionInfo.fromJson(mapNativeErrors { PlatformInfoNative.protocolVersionInfo(handle) })
}

/**
 * The Platform status, read with proofs: port of Swift
 * `SDK.getStatus() async -> [String: Any]`, over
 * `dash_sdk_get_platform_status`. Returns the JSON object Rust writes
 * (`version`, `network`, `blockHeight`, `coreHeight`: the protocol version of
 * the newest epoch and the heights of its first block), as text.
 */
suspend fun Sdk.platformStatus(): String = queryGate.op {
    withContext(Dispatchers.IO) {
        mapNativeErrors { PlatformInfoNative.platformStatus(handle) }
    }
}

/**
 * The finalized epoch infos: port of Swift
 * `SDK.getFinalizedEpochInfos(startEpoch:count:ascending:)`, which reads the
 * epochs query (`dash_sdk_system_get_epochs_info`), as this does through
 * [SystemQueries.epochsInfo]: both SDKs return the same epochs for the same
 * arguments. [startEpoch] null starts from epoch 0 when [ascending]; [count]
 * 0 (the default) asks for the SDK's default page of 100 epochs. Returns
 * the JSON array of epochs; `[]` when the query answers none, as the Swift
 * SDK's `getEpochsInfo` does.
 */
suspend fun Sdk.finalizedEpochInfos(
    startEpoch: Long? = null,
    count: Int = 0,
    ascending: Boolean = true,
): String {
    require(startEpoch == null || startEpoch in 0..UInt.MAX_VALUE.toLong()) {
        "startEpoch must be a 32-bit epoch index, got $startEpoch"
    }
    require(count >= 0) { "count must be non-negative, got $count" }
    return system.epochsInfo(startEpoch?.toString(), count, ascending) ?: "[]"
}
