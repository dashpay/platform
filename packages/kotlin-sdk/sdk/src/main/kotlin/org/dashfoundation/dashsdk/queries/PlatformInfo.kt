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
 * @property zeroPriceIsFree whether the verified network carries out a purchase
 *   at a price of 0, which makes a document or token priced at 0 free to anyone
 *   who may buy it, for the fees alone; null before any proved response.
 */
@Serializable
data class ProtocolVersionInfo(
    val verifiedVersion: Long? = null,
    val effectiveVersion: Long,
    val maximumSupportedVersion: Long,
    val newerProtocolAvailable: Boolean,
    val zeroPriceIsFree: Boolean? = null,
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
 * the newest epoch and the heights of the latest Platform block of the node
 * that answered), as text.
 */
suspend fun Sdk.platformStatus(): String = queryGate.op {
    withContext(Dispatchers.IO) {
        mapNativeErrors { PlatformInfoNative.platformStatus(handle) }
    }
}

/**
 * The finalized epoch infos: port of Swift
 * `SDK.getFinalizedEpochInfos(startEpoch:count:ascending:)`, over
 * `dash_sdk_system_get_finalized_epoch_infos`, read with a proof.
 *
 * An epoch is finalized once it has ended and Platform has recorded what it
 * paid out, so the running epoch is never listed. Looks at [count]
 * consecutive epochs, up from [startEpoch] and oldest first when [ascending],
 * else down from it and newest first. [startEpoch] null is epoch 0 when
 * [ascending] and is refused otherwise; [count] 0 (the default) asks for the
 * SDK's default of 100 epochs.
 *
 * Returns a JSON array, `[]` when none is finalized. Each entry has the keys
 * of a [SystemQueries.epochsInfo] entry, and `total_blocks_in_epoch`,
 * `next_epoch_start_core_block_height`, the fee and reward totals in credits
 * (`total_processing_fees`, `total_distributed_storage_fees`,
 * `total_created_storage_fees`, `core_block_rewards`,
 * `total_distributed_archive_fees`, `total_created_archive_fees`) and
 * `block_proposers` (`pro_tx_hash`, `count`).
 */
suspend fun Sdk.finalizedEpochInfos(
    startEpoch: Long? = null,
    count: Int = 0,
    ascending: Boolean = true,
): String = queryGate.op {
    require(startEpoch == null || startEpoch in 0..UInt.MAX_VALUE.toLong()) {
        "startEpoch must be a 32-bit epoch index, got $startEpoch"
    }
    require(count >= 0) { "count must be non-negative, got $count" }
    withContext(Dispatchers.IO) {
        mapNativeErrors {
            PlatformInfoNative.finalizedEpochInfos(handle, startEpoch?.toString(), count, ascending)
        }
    }
}
