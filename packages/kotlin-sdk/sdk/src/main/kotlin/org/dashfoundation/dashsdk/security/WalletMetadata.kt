package org.dashfoundation.dashsdk.security

import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json

/**
 * A wallet's user-facing metadata, kept in [WalletStorage] beside its
 * mnemonic so it survives a wipe of the Room database (orphan-mnemonic
 * recovery, an app reinstall with restored data). Port of Swift
 * `WalletKeychainMetadata` (`Core/Wallet/WalletStorage.swift`), with the same
 * JSON field names, so the two SDKs read one shape.
 *
 * Only fields the user chose (name, description, networks) and the value
 * that cannot be recomputed cheaply ([birthHeight], the SPV tip at the
 * wallet's creation) belong here; derived or cached state such as a synced
 * height belongs in the database.
 *
 * @property name the display name the user gave the wallet.
 * @property walletDescription a free-form description the user typed.
 * @property networks the networks the user enabled on the wallet, as
 *   [org.dashfoundation.dashsdk.Network.networkName] codes (`"mainnet"`,
 *   `"testnet"`, `"devnet"`, `"regtest"`). Strings, so a code a newer client
 *   writes is skipped, not fatal, on an older one.
 * @property birthHeight the SPV chain tip when the wallet was created (an
 *   unsigned 32-bit height); null when not captured.
 */
@Serializable
data class WalletMetadata(
    val name: String? = null,
    val walletDescription: String? = null,
    val networks: List<String>? = null,
    val birthHeight: Long? = null,
) {
    init {
        require(birthHeight == null || birthHeight in 0..UInt.MAX_VALUE.toLong()) {
            "birthHeight must be an unsigned 32-bit height, got $birthHeight"
        }
    }

    internal companion object {
        private val json = Json { ignoreUnknownKeys = true }

        fun encode(metadata: WalletMetadata): String = json.encodeToString(serializer(), metadata)

        /**
         * The metadata of [text], or null for a blob that does not decode: a
         * corrupted blob reads as "no metadata", as in the Swift SDK, so the
         * wallet can still be recovered.
         */
        fun decodeOrNull(text: String): WalletMetadata? = try {
            json.decodeFromString(serializer(), text)
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }
}

