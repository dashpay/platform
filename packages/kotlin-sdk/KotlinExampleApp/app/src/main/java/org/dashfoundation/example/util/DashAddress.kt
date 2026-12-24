package org.dashfoundation.example.util

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.keywallet.Address
import org.dashfoundation.dashsdk.queries.PlatformAddressText

/**
 * Recipient-address family detection + Orchard display encoding — port of
 * `DashAddress.swift` (SwiftExampleApp/Core/Models). Drives the send
 * screen's flow routing (Core / Platform / Shielded recipient) and the
 * Receive sheet's shielded tab.
 *
 * Platform and Orchard detection only: a matched address is re-validated
 * authoritatively on the Rust side when the transition is built
 * (`PlatformAddress::from_bech32m_string`, `OrchardAddress::from_raw_bytes`).
 * A Core address is validated by Rust here, as in Swift: Base58Check and
 * network, through the SDK's `Address.validate`.
 */
sealed interface DashAddressType {
    /** Base58Check Core L1 address (25-byte decoded payload). */
    data class Core(val address: String) : DashAddressType

    /** 21-byte bech32m Platform payload: type byte (0xb0/0x80) + 20-byte hash. */
    data class Platform(val payload21: ByteArray) : DashAddressType

    /** 43-byte raw Orchard payment address (11-byte diversifier + 32-byte pk_d). */
    data class Orchard(val raw43: ByteArray) : DashAddressType

    data object Unknown : DashAddressType
}

object DashAddress {

    /** Bech32m type byte marking an Orchard payload (← DashAddress.swift:41). */
    private const val ORCHARD_TYPE_BYTE = 0x10

    /** Bech32m type bytes marking a Platform payload (← DashAddress.swift:34). */
    private const val PLATFORM_P2PKH_TYPE_BYTE = 0xb0
    private const val PLATFORM_P2SH_TYPE_BYTE = 0x80
    private const val PLATFORM_P2PQKH_TYPE_BYTE = 0x00
    private const val PLATFORM_P2PQSH_TYPE_BYTE = 0xd8

    /** DIP-0018 HRP: `dash` on mainnet, `tdash` everywhere else. */
    fun hrp(network: Network): String =
        if (network == Network.MAINNET) "dash" else "tdash"

    /**
     * Parse any address string and detect its family — port of
     * `DashAddress.parse(_:network:)`. Platform and Orchard share the
     * dash/tdash HRP and are distinguished by the payload's leading type
     * byte (0xb0/0x80 = platform, 0x10 = orchard).
     *
     * Text that is not a Platform or Orchard address is a Core address when
     * [isValidCoreAddress] accepts it for [network], which by default is
     * Rust's `Address.validate`: Rust owns the Base58Check, payload and
     * network-prefix rules. JVM tests, which do not load the native library,
     * pass their own check.
     */
    fun parse(
        input: String,
        network: Network,
        isValidCoreAddress: (String, Network) -> Boolean = Address::validate,
    ): DashAddressType {
        val trimmed = input.trim()
        if (trimmed.isEmpty()) return DashAddressType.Unknown

        // 1. bech32m (Platform / Orchard).
        val decoded = Bech32m.decode(trimmed)
        if (decoded != null && decoded.hrp == hrp(network)) {
            val data = decoded.data
            if (data.size == 21) {
                val typeByte = data[0].toInt() and 0xff
                if (typeByte == PLATFORM_P2PKH_TYPE_BYTE || typeByte == PLATFORM_P2SH_TYPE_BYTE) {
                    return DashAddressType.Platform(data)
                }
            }
            if (data.size == 44 && (data[0].toInt() and 0xff) == ORCHARD_TYPE_BYTE) {
                return DashAddressType.Orchard(data.copyOfRange(1, 44))
            }
            return DashAddressType.Unknown
        }

        // 2. Core: Rust decides (← DashAddress.swift `Address.validate`).
        if (isValidCoreAddress(trimmed, network)) {
            return DashAddressType.Core(trimmed)
        }

        return DashAddressType.Unknown
    }

    /**
     * The bech32m text of the Platform address with the storage bytes
     * [storageBytes] (its storage type byte, then the hash), or null when it
     * has none. Rust decides: the text is returned only when [decode], by
     * default its own `PlatformAddress::from_bech32m_string`, reads it back as
     * exactly these bytes, so it can never name another address. JVM tests,
     * which do not load the native library, pass their own.
     */
    fun encodePlatform(
        storageBytes: ByteArray,
        network: Network,
        decode: (String) -> ByteArray = PlatformAddressText::storageBytes,
    ): String? {
        val typeByte = when (storageBytes.firstOrNull()?.toInt()) {
            0 -> PLATFORM_P2PKH_TYPE_BYTE
            1 -> PLATFORM_P2SH_TYPE_BYTE
            2 -> PLATFORM_P2PQKH_TYPE_BYTE
            3 -> PLATFORM_P2PQSH_TYPE_BYTE
            else -> return null
        }
        val payload = storageBytes.copyOf().also { it[0] = typeByte.toByte() }
        return Bech32m.encode(hrp(network), payload)
            ?.takeIf { text -> runCatching { decode(text) }.getOrNull().contentEquals(storageBytes) }
    }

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
