package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.keywallet.Address
import org.dashfoundation.dashsdk.queries.PlatformAddressText
import org.dashfoundation.dashsdk.wallet.PlatformAddressDestination

/**
 * Recipient-address family detection + Orchard display encoding — port of
 * `DashAddress.swift` (SwiftExampleApp/Core/Models). Drives the send
 * screen's flow routing (Core / Platform / Shielded recipient) and the
 * Receive sheet's shielded tab.
 *
 * Rust reads a Platform address here ([PlatformAddressText.storageBytes]) and
 * validates a Core one (Base58Check and network, `Address.validate`), as in
 * Swift. Orchard is detection only: a matched address is re-validated on the
 * Rust side when the transition is built (`OrchardAddress::from_raw_bytes`).
 */
sealed interface DashAddressType {
    /** Base58Check Core L1 address (25-byte decoded payload). */
    data class Core(val address: String) : DashAddressType

    /**
     * A Platform address of any type (P2PKH, P2SH, P2PQKH, P2PQSH), in the
     * form the calls that pay one take it. Which types the network credits is
     * Rust's decision, made when the payment is submitted.
     */
    data class Platform(val destination: PlatformAddressDestination) : DashAddressType

    /** 43-byte raw Orchard payment address (11-byte diversifier + 32-byte pk_d). */
    data class Orchard(val raw43: ByteArray) : DashAddressType

    data object Unknown : DashAddressType
}

object DashAddress {

    /** Bech32m type byte marking an Orchard payload (← DashAddress.swift:41). */
    private const val ORCHARD_TYPE_BYTE = 0x10

    /** DIP-0018 HRP: `dash` on mainnet, `tdash` everywhere else. */
    fun hrp(network: Network): String =
        if (network == Network.MAINNET) "dash" else "tdash"

    /**
     * Parse any address string and detect its family — port of
     * `DashAddress.parse(_:network:)`. Platform and Orchard share the
     * dash/tdash HRP; the payload's leading type byte 0x10 marks Orchard, and
     * anything else is a Platform address when [platformStorageBytes] reads
     * one: its checksum, type byte and hash length are Rust's to judge. Rust
     * accepts either HRP, so the network is matched here.
     *
     * Text that is not a Platform or Orchard address is a Core address when
     * [isValidCoreAddress] accepts it for [network], which by default is
     * Rust's `Address.validate`: Rust owns the Base58Check, payload and
     * network-prefix rules. JVM tests, which do not load the native library,
     * pass their own checks.
     */
    fun parse(
        input: String,
        network: Network,
        isValidCoreAddress: (String, Network) -> Boolean = Address::validate,
        platformStorageBytes: (String) -> ByteArray = PlatformAddressText::storageBytes,
    ): DashAddressType {
        val trimmed = input.trim()
        if (trimmed.isEmpty()) return DashAddressType.Unknown

        // 1. bech32m (Platform / Orchard).
        val decoded = Bech32m.decode(trimmed)
        if (decoded != null && decoded.hrp == hrp(network)) {
            if (isOrchard(decoded)) {
                return orchardRaw43(decoded)?.let(DashAddressType::Orchard) ?: DashAddressType.Unknown
            }
            return try {
                DashAddressType.Platform(PlatformAddressDestination(platformStorageBytes(trimmed)))
            } catch (_: DashSdkError) {
                DashAddressType.Unknown
            }
        }

        // 2. Core: Rust decides (← DashAddress.swift `Address.validate`).
        if (isValidCoreAddress(trimmed, network)) {
            return DashAddressType.Core(trimmed)
        }

        return DashAddressType.Unknown
    }

    /** The 43 raw bytes of [input] when it is an Orchard address on [network], or null. */
    fun parseOrchard(input: String, network: Network): ByteArray? =
        Bech32m.decode(input.trim())
            ?.takeIf { it.hrp == hrp(network) && isOrchard(it) }
            ?.let(::orchardRaw43)

    private fun isOrchard(decoded: Bech32m.Decoded): Boolean =
        decoded.data.isNotEmpty() && (decoded.data[0].toInt() and 0xff) == ORCHARD_TYPE_BYTE

    private fun orchardRaw43(decoded: Bech32m.Decoded): ByteArray? =
        decoded.data.takeIf { it.size == 44 }?.copyOfRange(1, 44)

    /**
     * Encode a raw 43-byte Orchard address as its bech32m display string —
     * port of `DashAddress.encodeOrchard(rawBytes:network:)`: prepend the
     * 0x10 type byte, then bech32m-encode under the dash/tdash HRP.
     * Returns null for a wrong-length input.
     */
    fun encodeOrchard(rawBytes: ByteArray, network: Network): String? {
        if (rawBytes.size != 43) return null
        return Bech32m.encode(hrp(network), byteArrayOf(ORCHARD_TYPE_BYTE.toByte()) + rawBytes)
    }
}
