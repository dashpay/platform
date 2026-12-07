package org.dashfoundation.example.ui.diagnostics

import org.dashfoundation.dashsdk.queries.PlatformAddressText

/**
 * The storage bytes of a Platform address typed into the address query forms, of any type:
 * a bech32m address (`dash1…`/`tdash1…`), which Rust reads
 * ([PlatformAddressText.storageBytes]), or the hex of the storage bytes. Port of how
 * `Addresses.getInfo(address:)` and `GetAddressesPublicKeysViewModel.swift` read a line.
 *
 * Which bytes form an address is Rust's to judge: hex of any length passes here, and the
 * query refuses a malformed address.
 *
 * @throws org.dashfoundation.dashsdk.errors.DashSdkError with Rust's reason for a bech32m
 *   string that is not a Platform address, and [IllegalArgumentException] for input that is
 *   neither bech32m nor hex.
 */
internal fun addressStorageBytes(input: String): ByteArray {
    val trimmed = input.trim()
    if (looksLikePlatformBech32m(trimmed)) return PlatformAddressText.storageBytes(trimmed)
    return hexToBytes(trimmed)
        ?: throw IllegalArgumentException("neither a bech32m address nor hex")
}

/**
 * Whether [input] starts with a Platform HRP and separator, which picks the bech32m reader
 * over hex (detection only, as Swift's `Bech32m.looksLikePlatformAddress`; Rust validates).
 * No hex string can match, as neither prefix is hex.
 */
private fun looksLikePlatformBech32m(input: String): Boolean {
    val lower = input.lowercase()
    return lower.startsWith("dash1") || lower.startsWith("tdash1")
}

/** The bytes of a non-empty, even-length hex string, or null. */
private fun hexToBytes(input: String): ByteArray? {
    if (input.isEmpty() || input.length % 2 != 0) return null
    if (!input.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' }) return null
    return input.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
}

/**
 * The storage bytes of every non-blank entry of [text], or the first bad entry's failure. An
 * entry is numbered where it stands in [text], blank entries included, so the failure names
 * the line as typed ("Line 3"), or the entry ("Entry 3") when [separators] split more than
 * lines.
 */
internal fun addressLinesStorageBytes(text: String, separators: Array<String> = arrayOf("\n")): Result<List<ByteArray>> {
    val label = if (separators.contentEquals(arrayOf("\n"))) "Line" else "Entry"
    val addresses = ArrayList<ByteArray>()
    text.split(*separators).forEachIndexed { index, entry ->
        val trimmed = entry.trim()
        if (trimmed.isEmpty()) return@forEachIndexed
        val bytes = runCatching { addressStorageBytes(trimmed) }.getOrElse { error ->
            return Result.failure(
                IllegalArgumentException("$label ${index + 1}: ${error.message ?: "not an address"}", error),
            )
        }
        addresses.add(bytes)
    }
    return Result.success(addresses)
}
